use crate::engine::executor::{execute_file_plan, verify_file_chunks_parallel, ExecutionConfig};
use crate::engine::manifest::{ChunkEntry, FileManifestEntry};
use crate::engine::planner::build_file_plan;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyntheticTestResult {
    pub file_size_mb: f64,
    pub raw_move_chunks: usize,
    pub coalesced_extents: usize,
    pub cycle_spills: usize,
    pub simulated_crash_recovered: bool,
    pub elapsed_ms: u128,
    pub throughput_mb_s: f64,
    pub byte_exact_verified: bool,
}

fn hash_bytes(data: &[u8]) -> String {
    hex::encode(Sha1::digest(data))
}

/// Runs a realistic synthetic UE5 `.ucas` in-place patch + simulated mid-write crash + WAL recovery
/// inside a temporary directory (zero risk to real game files).
pub fn run_synthetic_crash_benchmark(size_mb: usize) -> Result<SyntheticTestResult> {
    let chunk_size: usize = 256 * 1024; // 256 KB chunks
    let num_chunks = (size_mb * 1024 * 1024) / chunk_size;

    let temp_dir = std::env::temp_dir().join("patchforge_synthetic_bench");
    std::fs::create_dir_all(&temp_dir)?;
    let target_path = temp_dir.join("synthetic_pakchunk0.ucas");

    // 1. Build initial deterministic "old" file
    let mut old_chunks_data: Vec<Vec<u8>> = Vec::with_capacity(num_chunks);
    let mut old_manifest_chunks = Vec::with_capacity(num_chunks);
    {
        let mut f = File::create(&target_path)?;
        for i in 0..num_chunks {
            let mut buf = vec![0u8; chunk_size];
            let seed = (i as u32).wrapping_mul(2654435761);
            for (j, b) in buf.iter_mut().enumerate() {
                *b = ((seed.wrapping_add(j as u32)) & 0xFF) as u8;
            }
            f.write_all(&buf)?;
            old_manifest_chunks.push(ChunkEntry {
                sha1: hash_bytes(&buf),
                offset: (i * chunk_size) as u64,
                uncompressed_len: chunk_size as u64,
                compressed_len: (chunk_size / 2) as u64,
            });
            old_chunks_data.push(buf);
        }
        f.sync_all()?;
    }

    let old_manifest = FileManifestEntry {
        filename: "synthetic_pakchunk0.ucas".into(),
        total_size: (num_chunks * chunk_size) as u64,
        flags: 0,
        sha1: String::new(),
        link_target: None,
        chunks: old_manifest_chunks,
    };

    // 2. Construct mutated "new" file mimicking a UE5 patch:
    //    - Insert 4 brand-new chunks near the start (shifts everything right!)
    //    - Swap two large multi-MB blocks (creates a true dependency cycle!)
    //    - Drop 2 chunks near the end (tests truncation / size change)
    let mut new_manifest_chunks = Vec::new();
    let mut download_store: HashMap<String, Vec<u8>> = HashMap::new();
    let mut offset = 0u64;

    // 4 brand new chunks inserted at front
    for k in 0..4 {
        let buf = vec![(0xA0 + k) as u8; chunk_size];
        let h = hash_bytes(&buf);
        new_manifest_chunks.push(ChunkEntry {
            sha1: h.clone(),
            offset,
            uncompressed_len: chunk_size as u64,
            compressed_len: (chunk_size / 2) as u64,
        });
        download_store.insert(h, buf);
        offset += chunk_size as u64;
    }

    // Reorder existing chunks: swap middle third with last third to force cycles
    let mid = num_chunks / 2;
    let mut order: Vec<usize> = (0..num_chunks.saturating_sub(2)).collect();
    if order.len() > mid + 8 {
        for k in 0..8 {
            order.swap(4 + k, mid + k);
        }
    }

    for idx in order {
        let data = &old_chunks_data[idx];
        new_manifest_chunks.push(ChunkEntry {
            sha1: hash_bytes(data),
            offset,
            uncompressed_len: chunk_size as u64,
            compressed_len: (chunk_size / 2) as u64,
        });
        offset += chunk_size as u64;
    }

    let new_manifest = FileManifestEntry {
        filename: "synthetic_pakchunk0.ucas".into(),
        total_size: offset,
        flags: 0,
        sha1: String::new(),
        link_target: None,
        chunks: new_manifest_chunks,
    };

    let t0 = Instant::now();
    let plan = build_file_plan(Some(&old_manifest), &new_manifest, 64 * 1024 * 1024, 100);

    // 3. Pass 1: Intentionally crash halfway through the move ops to prove WAL recovery works!
    let crash_op = (plan.ops.len() / 2).max(1);
    let crash_cfg = ExecutionConfig {
        io_window_bytes: 2 * 1024 * 1024,
        ram_budget_bytes: 64 * 1024 * 1024,
        enable_wal: true,
        simulate_crash_after_op: Some(crash_op),
    };

    let crash_res = execute_file_plan(
        &target_path,
        &plan,
        &new_manifest.sha1,
        &crash_cfg,
        |c| Ok(download_store.get(&c.sha1).unwrap().clone()),
        |_, _| {},
    );
    let simulated_crash_recovered = crash_res.is_err();

    // 4. Pass 2: Resume seamlessly from `.patchforge.wal` and finish the patch!
    let resume_cfg = ExecutionConfig {
        io_window_bytes: 2 * 1024 * 1024,
        ram_budget_bytes: 64 * 1024 * 1024,
        enable_wal: true,
        simulate_crash_after_op: None,
    };

    execute_file_plan(
        &target_path,
        &plan,
        &new_manifest.sha1,
        &resume_cfg,
        |c| Ok(download_store.get(&c.sha1).unwrap().clone()),
        |_, _| {},
    )?;

    let elapsed_ms = t0.elapsed().as_millis().max(1);

    // 5. Parallel hardware-accelerated SHA-1 verification of every single chunk
    let bad = verify_file_chunks_parallel(&target_path, &new_manifest, None)?;
    let _ = std::fs::remove_dir_all(&temp_dir);

    let throughput_mb_s = (plan.report.shift_bytes as f64 / (1024.0 * 1024.0))
        / (elapsed_ms as f64 / 1000.0);

    Ok(SyntheticTestResult {
        file_size_mb: size_mb as f64,
        raw_move_chunks: plan.report.raw_move_chunk_count,
        coalesced_extents: plan.report.extent_count,
        cycle_spills: plan.report.cycle_spills,
        simulated_crash_recovered,
        elapsed_ms,
        throughput_mb_s,
        byte_exact_verified: bad.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_synthetic_ue5_patch_and_wal_crash_recovery() {
        let res = run_synthetic_crash_benchmark(16).expect("benchmark failed");
        println!("Synthetic Crash-Recovery Benchmark: {:#?}", res);
        assert!(res.simulated_crash_recovered, "Expected simulated crash to trigger");
        assert!(res.byte_exact_verified, "SHA-1 verification failed after WAL recovery!");
        assert!(
            res.coalesced_extents < res.raw_move_chunks,
            "Extent coalescing should dramatically reduce move operations"
        );
    }
}
