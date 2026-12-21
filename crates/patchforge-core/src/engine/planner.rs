use crate::engine::manifest::{
    BlockState, ChunkEntry, FileChangeKind, FileDryRunReport, FileManifestEntry,
};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct MoveExtent {
    pub src: u64,
    pub dst: u64,
    pub len: u64,
}

/// Atomic execution step for in-place file transformation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PatchOp {
    /// Copy `len` bytes from `src` to `dst` inside the target file.
    /// Automatically streams back-to-front if `src < dst && src + len > dst`.
    Copy { src: u64, dst: u64, len: u64 },
    /// Spill `len` bytes from `src` into the RAM scratchpool (or WAL disk spill if RAM budget exceeded)
    /// to break a dependency cycle.
    Spill { spill_id: usize, src: u64, len: u64 },
    /// Restore previously spilled bytes into `dst`.
    Restore { spill_id: usize, dst: u64, len: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilePatchPlan {
    pub filename: String,
    pub old_size: u64,
    pub new_size: u64,
    pub ops: Vec<PatchOp>,
    pub downloads: Vec<ChunkEntry>,
    pub report: FileDryRunReport,
}

impl FilePatchPlan {
    /// Deterministic SHA-1 fingerprint tying a WAL journal strictly to one target file build plan.
    pub fn plan_fingerprint(&self, expected_file_sha1: &str) -> String {
        let mut hasher = Sha1::new();
        hasher.update(self.filename.as_bytes());
        hasher.update(self.old_size.to_le_bytes());
        hasher.update(self.new_size.to_le_bytes());
        hasher.update(expected_file_sha1.to_ascii_lowercase().as_bytes());
        if let Ok(encoded_ops) = bincode::serialize(&self.ops) {
            hasher.update(&encoded_ops);
        }
        for d in &self.downloads {
            hasher.update(d.offset.to_le_bytes());
            hasher.update(d.uncompressed_len.to_le_bytes());
            hasher.update(d.sha1.to_ascii_lowercase().as_bytes());
        }
        hex::encode(hasher.finalize())
    }
}

/// Coalesce adjacent `(src, dst, len)` moves into maximal contiguous extents.
/// Sorting by displacement `(dst - src)` first ensures identical-shift runs coalesce maximally
/// even when duplicate chunks reuse the same `src` offset.
pub fn coalesce_moves(mut raw_moves: Vec<MoveExtent>) -> Vec<MoveExtent> {
    if raw_moves.is_empty() {
        return Vec::new();
    }
    raw_moves.sort_unstable_by_key(|m| (m.dst as i128 - m.src as i128, m.src, m.dst));

    let mut extents = Vec::with_capacity(raw_moves.len() / 8 + 1);
    let mut cur = raw_moves[0];

    for m in raw_moves.into_iter().skip(1) {
        if cur.src + cur.len == m.src && cur.dst + cur.len == m.dst {
            cur.len += m.len;
        } else {
            extents.push(cur);
            cur = m;
        }
    }
    extents.push(cur);
    extents
}

#[inline]
fn ranges_overlap(a_start: u64, a_len: u64, b_start: u64, b_len: u64) -> bool {
    a_start < b_start.saturating_add(b_len) && b_start < a_start.saturating_add(a_len)
}

/// Builds the dependency graph over coalesced extents using sorted interval search,
/// performs topological sort, and breaks cycles by spilling the smallest extent in the cycle.
pub fn schedule_extents(
    extents: &[MoveExtent],
    ram_budget_bytes: u64,
) -> (Vec<PatchOp>, usize, u64, u64) {
    let n = extents.len();
    if n == 0 {
        return (Vec::new(), 0, 0, 0);
    }

    let mut by_src: Vec<usize> = (0..n).collect();
    by_src.sort_unstable_by_key(|&i| extents[i].src);

    let mut prefix_max_end = vec![0u64; n];
    let mut running_max = 0u64;
    for (pos, &idx) in by_src.iter().enumerate() {
        let end = extents[idx].src + extents[idx].len;
        if end > running_max {
            running_max = end;
        }
        prefix_max_end[pos] = running_max;
    }

    // Edge u -> v means u MUST execute BEFORE v because v.dst overlaps u.src.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree = vec![0usize; n];

    for v in 0..n {
        let v_dst = extents[v].dst;
        let v_end = v_dst + extents[v].len;

        let upper = by_src.partition_point(|&i| extents[i].src < v_end);
        let mut pos = upper;
        while pos > 0 {
            pos -= 1;
            if prefix_max_end[pos] <= v_dst {
                break;
            }
            let u = by_src[pos];
            if u != v && ranges_overlap(v_dst, extents[v].len, extents[u].src, extents[u].len) {
                adj[u].push(v);
                in_degree[v] += 1;
            }
        }
    }

    let mut done = vec![false; n];
    let mut queue: Vec<usize> = (0..n).filter(|&i| in_degree[i] == 0).collect();
    let mut ops = Vec::with_capacity(n + 16);
    let mut spilled: Vec<(usize, u64, u64)> = Vec::new();

    let mut remaining = n;
    let mut cycle_spills = 0usize;
    let mut current_ram_spill = 0u64;
    let mut peak_ram_spill = 0u64;
    let mut disk_spill_bytes = 0u64;

    while remaining > 0 {
        while let Some(u) = queue.pop() {
            if done[u] {
                continue;
            }
            done[u] = true;
            remaining -= 1;

            let ext = extents[u];
            if ext.src != ext.dst {
                ops.push(PatchOp::Copy {
                    src: ext.src,
                    dst: ext.dst,
                    len: ext.len,
                });
            }

            for &v in &adj[u] {
                if !done[v] {
                    in_degree[v] -= 1;
                    if in_degree[v] == 0 {
                        queue.push(v);
                    }
                }
            }
        }

        if remaining > 0 {
            // Break cycle: pick the smallest remaining extent to minimize spill footprint.
            let victim = (0..n)
                .filter(|&i| !done[i])
                .min_by_key(|&i| extents[i].len)
                .expect("remaining > 0 guarantees a victim");

            let ext = extents[victim];
            let spill_id = cycle_spills;
            cycle_spills += 1;

            if current_ram_spill.saturating_add(ext.len) <= ram_budget_bytes {
                current_ram_spill += ext.len;
                if current_ram_spill > peak_ram_spill {
                    peak_ram_spill = current_ram_spill;
                }
            } else {
                disk_spill_bytes = disk_spill_bytes.saturating_add(ext.len);
            }

            ops.push(PatchOp::Spill {
                spill_id,
                src: ext.src,
                len: ext.len,
            });
            spilled.push((spill_id, ext.dst, ext.len));

            done[victim] = true;
            remaining -= 1;
            for &v in &adj[victim] {
                if !done[v] {
                    in_degree[v] -= 1;
                    if in_degree[v] == 0 {
                        queue.push(v);
                    }
                }
            }
        }
    }

    for (spill_id, dst, len) in spilled {
        ops.push(PatchOp::Restore { spill_id, dst, len });
    }

    (ops, cycle_spills, peak_ram_spill, disk_spill_bytes)
}

/// Diffs an old file manifest against a new file manifest and builds a complete in-place plan.
pub fn build_file_plan(
    old_file: Option<&FileManifestEntry>,
    new_file: &FileManifestEntry,
    ram_budget_bytes: u64,
    block_map_buckets: usize,
) -> FilePatchPlan {
    let mut old_by_hash: HashMap<String, Vec<&ChunkEntry>> = HashMap::new();
    let old_size = old_file.map(|f| f.total_size).unwrap_or(0);

    if let Some(old) = old_file {
        for c in &old.chunks {
            old_by_hash
                .entry(c.sha1.to_ascii_lowercase())
                .or_default()
                .push(c);
        }
    }

    let mut raw_moves = Vec::new();
    let mut downloads = Vec::new();
    let mut unchanged_bytes = 0u64;
    let mut shift_bytes = 0u64;
    let mut download_bytes_compressed = 0u64;
    let mut download_bytes_uncompressed = 0u64;

    let buckets = block_map_buckets.max(1);
    let mut block_map = vec![BlockState::Unchanged; buckets];
    let total_size_f = (new_file.total_size.max(1)) as f64;

    let mark_block = |map: &mut [BlockState], offset: u64, len: u64, state: BlockState| {
        if len == 0 {
            return;
        }
        let start_b = ((offset as f64 / total_size_f) * buckets as f64) as usize;
        let end_b = ((((offset + len) as f64) / total_size_f) * buckets as f64).ceil() as usize;
        for b in start_b.min(buckets - 1)..end_b.min(buckets) {
            match (map[b], state) {
                (BlockState::Downloaded, _) => {}
                (_, BlockState::Downloaded) => map[b] = BlockState::Downloaded,
                (BlockState::Unchanged, BlockState::Shifted) => map[b] = BlockState::Shifted,
                _ => {}
            }
        }
    };

    for new_chunk in &new_file.chunks {
        let key = new_chunk.sha1.to_ascii_lowercase();
        if let Some(candidates) = old_by_hash.get(key.as_str()) {
            if candidates
                .iter()
                .any(|c| c.offset == new_chunk.offset && c.uncompressed_len == new_chunk.uncompressed_len)
            {
                unchanged_bytes += new_chunk.uncompressed_len;
                continue;
            }
            if let Some(src_chunk) = candidates
                .iter()
                .find(|c| c.uncompressed_len == new_chunk.uncompressed_len)
            {
                raw_moves.push(MoveExtent {
                    src: src_chunk.offset,
                    dst: new_chunk.offset,
                    len: new_chunk.uncompressed_len,
                });
                shift_bytes += new_chunk.uncompressed_len;
                mark_block(
                    &mut block_map,
                    new_chunk.offset,
                    new_chunk.uncompressed_len,
                    BlockState::Shifted,
                );
                continue;
            }
        }

        download_bytes_compressed += new_chunk.compressed_len;
        download_bytes_uncompressed += new_chunk.uncompressed_len;
        mark_block(
            &mut block_map,
            new_chunk.offset,
            new_chunk.uncompressed_len,
            BlockState::Downloaded,
        );
        downloads.push(new_chunk.clone());
    }

    let raw_move_chunk_count = raw_moves.len();
    let extents = coalesce_moves(raw_moves);
    let extent_count = extents.len();
    let (ops, cycle_spills, ram_scratch_peak_bytes, disk_spill_bytes) =
        schedule_extents(&extents, ram_budget_bytes);

    let status = if old_file.is_none() {
        FileChangeKind::Added
    } else if download_bytes_uncompressed == 0
        && shift_bytes == 0
        && new_file.total_size < old_size
    {
        FileChangeKind::Truncated
    } else {
        FileChangeKind::Modified
    };

    let report = FileDryRunReport {
        filename: new_file.filename.clone(),
        status,
        old_size,
        new_size: new_file.total_size,
        unchanged_bytes,
        shift_bytes,
        download_bytes_compressed,
        download_bytes_uncompressed,
        extent_count,
        raw_move_chunk_count,
        cycle_spills,
        ram_scratch_peak_bytes,
        disk_spill_bytes,
        block_map,
    };

    FilePatchPlan {
        filename: new_file.filename.clone(),
        old_size,
        new_size: new_file.total_size,
        ops,
        downloads,
        report,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(sha1: &str, offset: u64, len: u64) -> ChunkEntry {
        ChunkEntry {
            sha1: sha1.to_string(),
            offset,
            uncompressed_len: len,
            compressed_len: len / 2,
        }
    }

    #[test]
    fn coalesces_duplicate_src_runs_with_same_displacement() {
        let moves = vec![
            MoveExtent { src: 0, dst: 100, len: 100 },
            MoveExtent { src: 0, dst: 400, len: 100 },
            MoveExtent { src: 100, dst: 200, len: 100 },
            MoveExtent { src: 100, dst: 500, len: 100 },
        ];
        let coalesced = coalesce_moves(moves);
        assert_eq!(
            coalesced,
            vec![
                MoveExtent { src: 0, dst: 100, len: 200 },
                MoveExtent { src: 0, dst: 400, len: 200 },
            ]
        );
    }

    #[test]
    fn schedules_cycle_breaking_and_zero_byte_added_file() {
        let new_zero = FileManifestEntry {
            filename: "empty.txt".into(),
            total_size: 0,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: vec![],
        };
        let plan_zero = build_file_plan(None, &new_zero, 1024 * 1024, 32);
        assert_eq!(plan_zero.report.status, FileChangeKind::Added);
        assert!(plan_zero.ops.is_empty());

        let old_f = FileManifestEntry {
            filename: "pak.ucas".into(),
            total_size: 2000,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: vec![chunk("aaaa", 0, 1000), chunk("bbbb", 1000, 1000)],
        };
        let new_f = FileManifestEntry {
            filename: "pak.ucas".into(),
            total_size: 2000,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: vec![chunk("bbbb", 0, 1000), chunk("aaaa", 1000, 1000)],
        };
        let plan = build_file_plan(Some(&old_f), &new_f, 4096, 16);
        assert_eq!(plan.report.cycle_spills, 1);
        assert!(plan.ops.iter().any(|op| matches!(op, PatchOp::Spill { .. })));
        assert!(plan.ops.iter().any(|op| matches!(op, PatchOp::Restore { .. })));
    }

    #[test]
    fn resolves_three_way_cycle_and_tracks_fingerprint() {
        let old_f = FileManifestEntry {
            filename: "cycle3.ucas".into(),
            total_size: 3000,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: vec![
                chunk("aaa", 0, 1000),
                chunk("bbb", 1000, 1000),
                chunk("ccc", 2000, 1000),
            ],
        };
        let new_f = FileManifestEntry {
            filename: "cycle3.ucas".into(),
            total_size: 3000,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: vec![
                chunk("bbb", 0, 1000),
                chunk("ccc", 1000, 1000),
                chunk("aaa", 2000, 1000),
            ],
        };
        let plan = build_file_plan(Some(&old_f), &new_f, 1024 * 1024, 16);
        assert_eq!(plan.report.cycle_spills, 1);
        assert_ne!(plan.plan_fingerprint("v1"), plan.plan_fingerprint("v2"));
    }
}
