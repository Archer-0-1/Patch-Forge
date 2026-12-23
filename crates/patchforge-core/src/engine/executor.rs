use crate::engine::manifest::{ChunkEntry, FileManifestEntry};
use crate::engine::planner::{FilePatchPlan, PatchOp};
use crate::engine::wal::{rename_with_retry, PatchWal};
use anyhow::{Context, Result};
use rayon::prelude::*;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::fs::FileExt;
#[cfg(unix)]
use std::os::unix::fs::FileExt;

pub fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> Result<()> {
    while !buf.is_empty() {
        #[cfg(windows)]
        let n = file.seek_read(buf, offset)?;
        #[cfg(unix)]
        let n = file.read_at(buf, offset)?;
        if n == 0 {
            anyhow::bail!("Unexpected EOF reading at offset {}", offset);
        }
        buf = &mut buf[n..];
        offset += n as u64;
    }
    Ok(())
}

pub fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> Result<()> {
    while !buf.is_empty() {
        #[cfg(windows)]
        let n = file.seek_write(buf, offset)?;
        #[cfg(unix)]
        let n = file.write_at(buf, offset)?;
        if n == 0 {
            anyhow::bail!("Write returned 0 bytes at offset {}", offset);
        }
        buf = &buf[n..];
        offset += n as u64;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ExecutionConfig {
    /// I/O window size in bytes (32 MB Safe Mode, 128 MB Turbo Mode).
    pub io_window_bytes: usize,
    /// RAM scratchpool budget for cycle breaking.
    pub ram_budget_bytes: u64,
    /// Enable crash-safe WAL redo-window journaling.
    pub enable_wal: bool,
    /// Optional test hook: simulate a hard crash after N ops.
    pub simulate_crash_after_op: Option<usize>,
}

impl Default for ExecutionConfig {
    fn default() -> Self {
        Self {
            io_window_bytes: 32 * 1024 * 1024,
            ram_budget_bytes: 2 * 1024 * 1024 * 1024,
            enable_wal: true,
            simulate_crash_after_op: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePrecheck {
    AlreadyUpToDate,
    ReadyToPatch,
    MismatchedSource(String),
}

/// Checks whether a target file is already at `new_file`, ready to patch (or resume WAL),
/// or corrupted/mismatched relative to `old_file` before any bytes are touched.
pub fn verify_file_precondition(
    target_path: &Path,
    old_file: Option<&FileManifestEntry>,
    new_file: &FileManifestEntry,
    has_move_ops: bool,
) -> Result<FilePrecheck> {
    // Always allow an interrupted WAL journal to finish cleanly.
    if PatchWal::wal_path_for(target_path).exists() {
        return Ok(FilePrecheck::ReadyToPatch);
    }

    if !target_path.exists() {
        if old_file.is_some() && has_move_ops {
            return Ok(FilePrecheck::MismatchedSource(format!(
                "Expected existing file {:?} to reuse unchanged extents, but it is missing on disk. Run Steam Verify Integrity.",
                target_path
            )));
        }
        return Ok(FilePrecheck::ReadyToPatch);
    }

    let disk_len = target_path.metadata()?.len();

    // Check if the file on disk is ALREADY the exact target build (critical for multi-file resume).
    if disk_len == new_file.total_size {
        if new_file.total_size == 0 {
            return Ok(FilePrecheck::AlreadyUpToDate);
        }
        if !new_file.chunks.is_empty() {
            let f = File::open(target_path)?;
            let sample = select_precheck_sample_indices(old_file, new_file);
            let mut all_match_new = true;
            for idx in sample {
                let c = &new_file.chunks[idx];
                let mut buf = vec![0u8; c.uncompressed_len as usize];
                if read_exact_at(&f, &mut buf, c.offset).is_err() {
                    all_match_new = false;
                    break;
                }
                let got = hex::encode(Sha1::digest(&buf));
                if !got.eq_ignore_ascii_case(&c.sha1) {
                    all_match_new = false;
                    break;
                }
            }
            if all_match_new {
                // If sizes or chunk lists differ from old_file, it's unambiguously the new build.
                // Confirm full file chunks with immediate short-circuit when old == new size.
                let same_as_old = old_file
                    .map(|o| o.total_size == new_file.total_size)
                    .unwrap_or(false);
                if !same_as_old || verify_file_matches_all_chunks_fast(target_path, new_file)? {
                    return Ok(FilePrecheck::AlreadyUpToDate);
                }
            }
        }
    }

    if let Some(old) = old_file {
        if has_move_ops {
            if disk_len != old.total_size {
                return Ok(FilePrecheck::MismatchedSource(format!(
                    "Source file {:?} size mismatch (expected {} bytes for old build, found {} bytes). Run Steam Verify Integrity before patching.",
                    target_path.file_name().unwrap_or_default(),
                    old.total_size,
                    disk_len
                )));
            }
            if !old.chunks.is_empty() {
                let f = File::open(target_path)?;
                for idx in sample_indices(old.chunks.len(), 8) {
                    let c = &old.chunks[idx];
                    let mut buf = vec![0u8; c.uncompressed_len as usize];
                    read_exact_at(&f, &mut buf, c.offset)?;
                    let got = hex::encode(Sha1::digest(&buf));
                    if !got.eq_ignore_ascii_case(&c.sha1) {
                        return Ok(FilePrecheck::MismatchedSource(format!(
                            "Source file {:?} failed old-build checksum spot check at offset {} (possible modified or corrupt file). Run Steam Verify Integrity before patching.",
                            target_path.file_name().unwrap_or_default(),
                            c.offset
                        )));
                    }
                }
            }
        }
    }

    Ok(FilePrecheck::ReadyToPatch)
}

fn sample_indices(total: usize, max_samples: usize) -> Vec<usize> {
    if total == 0 {
        return Vec::new();
    }
    if total <= max_samples {
        return (0..total).collect();
    }
    let mut out = Vec::with_capacity(max_samples);
    for i in 0..max_samples {
        let idx = (i * (total - 1)) / (max_samples - 1);
        if out.last().copied() != Some(idx) {
            out.push(idx);
        }
    }
    out
}

/// Picks precheck sample chunks prioritizing chunks that actually DIFFER from `old_file`
/// at the same offset. This prevents same-size large files (e.g. 19 GB `.ucas` with only a few MB
/// changed) from false-matching on unchanged chunks and triggering an unnecessary full-file scan.
fn select_precheck_sample_indices(
    old_file: Option<&FileManifestEntry>,
    new_file: &FileManifestEntry,
) -> Vec<usize> {
    let mut chosen = Vec::with_capacity(16);
    let mut seen = HashSet::with_capacity(16);

    if let Some(old) = old_file {
        let old_by_offset: HashMap<u64, (&str, u64)> = old
            .chunks
            .iter()
            .map(|c| (c.offset, (c.sha1.as_str(), c.uncompressed_len)))
            .collect();

        let diff_indices: Vec<usize> = new_file
            .chunks
            .iter()
            .enumerate()
            .filter_map(|(idx, nc)| match old_by_offset.get(&nc.offset) {
                Some(&(old_sha1, old_len))
                    if old_len == nc.uncompressed_len
                        && old_sha1.eq_ignore_ascii_case(&nc.sha1) =>
                {
                    None
                }
                _ => Some(idx),
            })
            .collect();

        if !diff_indices.is_empty() {
            for pos in sample_indices(diff_indices.len(), 12) {
                let idx = diff_indices[pos];
                if seen.insert(idx) {
                    chosen.push(idx);
                }
            }
        }
    }

    let extra_target = if chosen.is_empty() { 12 } else { 4 };
    for idx in sample_indices(new_file.chunks.len(), extra_target) {
        if seen.insert(idx) {
            chosen.push(idx);
        }
    }
    chosen
}

fn verify_thread_count() -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    cpus.saturating_sub(2).clamp(1, 8)
}

/// Short-circuiting parallel full-file verification: returns `false` as soon as the first
/// mismatched chunk is detected instead of hashing the entire file.
fn verify_file_matches_all_chunks_fast(
    target_path: &Path,
    manifest: &FileManifestEntry,
) -> Result<bool> {
    let file = Arc::new(File::open(target_path)?);
    let file_len = file.metadata()?.len();
    if file_len != manifest.total_size {
        return Ok(false);
    }
    let mut chunks: Vec<&ChunkEntry> = manifest.chunks.iter().collect();
    chunks.sort_unstable_by_key(|c| c.offset);

    let failed = Arc::new(AtomicBool::new(false));
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(verify_thread_count())
        .build()?;

    pool.install(|| {
        chunks.into_par_iter().for_each(|chunk| {
            if failed.load(Ordering::Relaxed) {
                return;
            }
            let mut buf = vec![0u8; chunk.uncompressed_len as usize];
            if read_exact_at(&file, &mut buf, chunk.offset).is_err() {
                failed.store(true, Ordering::Relaxed);
                return;
            }
            let got_hex = hex::encode(Sha1::digest(&buf));
            if !got_hex.eq_ignore_ascii_case(&chunk.sha1) {
                failed.store(true, Ordering::Relaxed);
            }
        });
    });

    Ok(!failed.load(Ordering::Relaxed))
}

/// Computes the exact chunk offsets to verify during Fast Verify:
/// all downloaded chunks, all Restore destinations, boundary chunks of all Copy moves,
/// and all chunks for files <= 64 MB.
pub fn select_fast_verify_offsets(plan: &FilePatchPlan, new_manifest: &FileManifestEntry) -> Option<Vec<u64>> {
    if new_manifest.total_size <= 64 * 1024 * 1024 {
        return None; // Full verify is instant under 64 MB
    }

    let mut offsets: HashSet<u64> = plan.downloads.iter().map(|c| c.offset).collect();
    let mut touched_ranges: Vec<(u64, u64)> = Vec::new();

    for op in &plan.ops {
        match *op {
            PatchOp::Restore { dst, len, .. } if len > 0 => {
                touched_ranges.push((dst, dst.saturating_add(len)));
            }
            PatchOp::Copy { dst, len, .. } if len > 0 => {
                // Always verify start, middle, and tail of every moved extent
                let head_end = dst.saturating_add(len.min(2 * 1024 * 1024));
                touched_ranges.push((dst, head_end));
                if len > 4 * 1024 * 1024 {
                    let mid = dst + len / 2;
                    touched_ranges.push((mid, (mid + 1024 * 1024).min(dst + len)));
                }
                let tail_start = dst.saturating_add(len.saturating_sub(2 * 1024 * 1024));
                touched_ranges.push((tail_start, dst.saturating_add(len)));
            }
            _ => {}
        }
    }

    if !touched_ranges.is_empty() {
        for c in &new_manifest.chunks {
            let c_start = c.offset;
            let c_end = c.offset.saturating_add(c.uncompressed_len);
            if touched_ranges
                .iter()
                .any(|&(rs, re)| c_start < re && rs < c_end)
            {
                offsets.insert(c.offset);
            }
        }
    }

    Some(offsets.into_iter().collect())
}

fn fast_spill_dir_for(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_os_string();
    s.push(".patchforge.fastspill");
    PathBuf::from(s)
}

fn stream_file_to_spill(
    src_file: &File,
    src_offset: u64,
    len: u64,
    spill_path: &Path,
    io_buf: &mut [u8],
    sync_before_rename: bool,
) -> Result<()> {
    if let Some(parent) = spill_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_path = spill_path.with_extension("bin.tmp");
    {
        let mut out = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)?;
        let mut done = 0u64;
        while done < len {
            let step = ((len - done) as usize).min(io_buf.len());
            read_exact_at(src_file, &mut io_buf[..step], src_offset + done)?;
            out.write_all(&io_buf[..step])?;
            done += step as u64;
        }
        if sync_before_rename {
            out.sync_data()?;
        }
    }
    rename_with_retry(&tmp_path, spill_path)?;
    Ok(())
}

fn stream_spill_to_file<P>(
    dst_file: &File,
    dst_offset: u64,
    len: u64,
    spill_path: &Path,
    io_buf: &mut [u8],
    mut on_step: P,
) -> Result<()>
where
    P: FnMut(u64),
{
    let mut inp = File::open(spill_path)
        .with_context(|| format!("Missing spill file {:?}", spill_path))?;
    let mut done = 0u64;
    while done < len {
        let step = ((len - done) as usize).min(io_buf.len());
        inp.read_exact(&mut io_buf[..step])?;
        write_all_at(dst_file, &io_buf[..step], dst_offset + done)?;
        done += step as u64;
        on_step(step as u64);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub enum ExecutionUpdate<'a> {
    Progress { done: u64, total: u64 },
    Status(&'a str),
}

pub fn execute_file_plan<F, P>(
    target_path: &Path,
    plan: &FilePatchPlan,
    expected_file_sha1: &str,
    config: &ExecutionConfig,
    chunk_loader: F,
    mut on_progress: P,
) -> Result<()>
where
    F: FnMut(&ChunkEntry) -> Result<Vec<u8>>,
    P: FnMut(u64, u64),
{
    execute_file_plan_with_updates(
        target_path,
        plan,
        expected_file_sha1,
        config,
        chunk_loader,
        |u| {
            if let ExecutionUpdate::Progress { done, total } = u {
                on_progress(done, total);
            }
        },
    )
}

pub fn execute_file_plan_with_updates<F, U>(
    target_path: &Path,
    plan: &FilePatchPlan,
    expected_file_sha1: &str,
    config: &ExecutionConfig,
    mut chunk_loader: F,
    mut on_update: U,
) -> Result<()>
where
    F: FnMut(&ChunkEntry) -> Result<Vec<u8>>,
    U: FnMut(ExecutionUpdate<'_>),
{
    if let Some(parent) = target_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(target_path)
        .with_context(|| format!("Failed to open {:?}", target_path))?;

    let current_len = file.metadata()?.len();
    if plan.new_size > current_len {
        file.set_len(plan.new_size)?;
    }

    let fingerprint = plan.plan_fingerprint(expected_file_sha1);

    // If an interrupted WAL exists, always resume it even if Turbo Mode was toggled.
    let existing_wal = PatchWal::open_existing(target_path)?;
    let mut wal = if let Some(w) = existing_wal {
        if !w.state.plan_fingerprint.is_empty() && w.state.plan_fingerprint != fingerprint {
            anyhow::bail!(
                "Interrupted WAL for {:?} belongs to a different build ({} != {}). Run Steam Verify Integrity before patching.",
                target_path.file_name().unwrap_or_default(),
                &w.state.plan_fingerprint[..8.min(w.state.plan_fingerprint.len())],
                &fingerprint[..8.min(fingerprint.len())]
            );
        }
        Some(w)
    } else if config.enable_wal {
        Some(PatchWal::create(
            target_path,
            fingerprint,
            plan.new_size,
            config.io_window_bytes,
            plan.ops.clone(),
        )?)
    } else {
        None
    };

    let fast_spill_dir = fast_spill_dir_for(target_path);
    let mut used_fast_spill = false;

    let mut ram_spills: HashMap<usize, Vec<u8>> = HashMap::new();
    let mut ram_used: u64 = 0;

    let total_work: u64 = plan
        .report
        .shift_bytes
        .saturating_add(plan.report.download_bytes_uncompressed)
        .max(1);
    let mut completed_bytes: u64 = 0;

    let mut resume_op_idx = 0usize;
    let mut resume_window_bytes_done = 0u64;

    if let Some(ref mut w) = wal {
        resume_op_idx = w.state.next_op_index;
        if let Some(pw) = w.state.pending_window.clone() {
            let payload = w.read_pending_window_payload(&pw)?;
            write_all_at(&file, &payload, pw.dst_offset)?;
            file.sync_data()?;
            resume_op_idx = pw.op_index;
            resume_window_bytes_done = pw.bytes_completed_after_this;
            w.clear_pending_window()?;
        }
    }

    let ops = wal
        .as_ref()
        .map(|w| w.state.ops.clone())
        .unwrap_or_else(|| plan.ops.clone());

    for (idx, op) in ops.iter().enumerate() {
        if idx < resume_op_idx {
            match *op {
                PatchOp::Copy { len, .. } | PatchOp::Restore { len, .. } => {
                    completed_bytes = completed_bytes.saturating_add(len);
                }
                _ => {}
            }
        }
    }
    completed_bytes = completed_bytes.saturating_add(resume_window_bytes_done);
    if completed_bytes > 0 {
        on_update(ExecutionUpdate::Progress {
            done: completed_bytes,
            total: total_work,
        });
    }

    let mut io_buf = vec![0u8; config.io_window_bytes.max(4096)];

    for (op_idx, op) in ops.iter().enumerate() {
        if op_idx < resume_op_idx {
            continue;
        }

        if let Some(crash_at) = config.simulate_crash_after_op {
            if op_idx == crash_at {
                anyhow::bail!("SIMULATED_CRASH_AT_OP_{}", op_idx);
            }
        }

        match *op {
            PatchOp::Copy { src, dst, len } => {
                if src == dst || len == 0 {
                    if let Some(ref mut w) = wal {
                        w.mark_op_committed(op_idx + 1)?;
                    }
                    continue;
                }

                let start_progress = if op_idx == resume_op_idx {
                    resume_window_bytes_done
                } else {
                    0
                };
                resume_window_bytes_done = 0;

                let is_self_overlap_right = src < dst && src + len > dst;
                let mut done = start_progress;

                while done < len {
                    let step = ((len - done) as usize).min(io_buf.len());
                    let slice = &mut io_buf[..step];

                    let (read_off, write_off) = if is_self_overlap_right {
                        let rel = len - done - step as u64;
                        (src + rel, dst + rel)
                    } else {
                        (src + done, dst + done)
                    };

                    read_exact_at(&file, slice, read_off)?;

                    if let Some(ref mut w) = wal {
                        w.record_pending_window(op_idx, write_off, done + step as u64, slice)?;
                    }

                    write_all_at(&file, slice, write_off)?;
                    done += step as u64;
                    completed_bytes += step as u64;
                    on_update(ExecutionUpdate::Progress {
                        done: completed_bytes,
                        total: total_work,
                    });
                }

                if let Some(ref mut w) = wal {
                    file.sync_data()?;
                    w.mark_op_committed(op_idx + 1)?;
                }
            }

            PatchOp::Spill { spill_id, src, len } => {
                if len >= 64 * 1024 * 1024 {
                    on_update(ExecutionUpdate::Status("Spilling cycle dependency"));
                }
                let fits_in_ram = ram_used.saturating_add(len) <= config.ram_budget_bytes
                    && usize::try_from(len).is_ok();

                if fits_in_ram {
                    let mut buf = vec![0u8; len as usize];
                    read_exact_at(&file, &mut buf, src)?;

                    if let Some(ref mut w) = wal {
                        w.ensure_spill_dir()?;
                        let p = w.spill_file_path(spill_id);
                        let tmp = p.with_extension("bin.tmp");
                        {
                            let mut f = OpenOptions::new()
                                .create(true)
                                .write(true)
                                .truncate(true)
                                .open(&tmp)?;
                            f.write_all(&buf)?;
                            f.sync_data()?;
                        }
                        rename_with_retry(&tmp, &p)?;
                    }

                    ram_used += len;
                    ram_spills.insert(spill_id, buf);
                } else if let Some(ref mut w) = wal {
                    w.ensure_spill_dir()?;
                    let p = w.spill_file_path(spill_id);
                    stream_file_to_spill(&file, src, len, &p, &mut io_buf, true)?;
                } else {
                    std::fs::create_dir_all(&fast_spill_dir)?;
                    used_fast_spill = true;
                    let p = fast_spill_dir.join(format!("spill_{}.bin", spill_id));
                    stream_file_to_spill(&file, src, len, &p, &mut io_buf, false)?;
                }

                if let Some(ref mut w) = wal {
                    w.mark_op_committed(op_idx + 1)?;
                }
            }

            PatchOp::Restore { spill_id, dst, len } => {
                if let Some(buf) = ram_spills.remove(&spill_id) {
                    ram_used = ram_used.saturating_sub(len);
                    let mut written = 0u64;
                    let chunk_step = io_buf.len().max(4096);
                    while (written as usize) < buf.len() {
                        let end = ((written as usize) + chunk_step).min(buf.len());
                        write_all_at(&file, &buf[written as usize..end], dst + written)?;
                        let step = (end - written as usize) as u64;
                        written += step;
                        completed_bytes += step;
                        on_update(ExecutionUpdate::Progress {
                            done: completed_bytes,
                            total: total_work,
                        });
                    }
                } else if let Some(ref w) = wal {
                    let p = w.spill_file_path(spill_id);
                    stream_spill_to_file(&file, dst, len, &p, &mut io_buf, |step| {
                        completed_bytes += step;
                        on_update(ExecutionUpdate::Progress {
                            done: completed_bytes,
                            total: total_work,
                        });
                    })?;
                } else {
                    let p = fast_spill_dir.join(format!("spill_{}.bin", spill_id));
                    stream_spill_to_file(&file, dst, len, &p, &mut io_buf, |step| {
                        completed_bytes += step;
                        on_update(ExecutionUpdate::Progress {
                            done: completed_bytes,
                            total: total_work,
                        });
                    })?;
                    let _ = std::fs::remove_file(&p);
                }

                if let Some(ref mut w) = wal {
                    file.sync_data()?;
                    w.remove_disk_spill(spill_id);
                    w.mark_op_committed(op_idx + 1)?;
                }
            }
        }
    }

    if !plan.downloads.is_empty() && plan.downloads.len() >= 64 {
        on_update(ExecutionUpdate::Status("Writing downloaded diff chunks"));
    }

    for chunk in &plan.downloads {
        let data = chunk_loader(chunk)?;
        if data.len() as u64 != chunk.uncompressed_len {
            anyhow::bail!(
                "Downloaded chunk {} size mismatch: expected {}, got {}",
                chunk.sha1,
                chunk.uncompressed_len,
                data.len()
            );
        }
        write_all_at(&file, &data, chunk.offset)?;
        completed_bytes += chunk.uncompressed_len;
        on_update(ExecutionUpdate::Progress {
            done: completed_bytes,
            total: total_work,
        });
    }

    on_update(ExecutionUpdate::Status("Flushing to disk"));
    file.set_len(plan.new_size)?;
    file.sync_all()?;

    if let Some(w) = wal {
        w.cleanup();
    }
    if used_fast_spill {
        let _ = std::fs::remove_dir_all(&fast_spill_dir);
    }

    Ok(())
}

pub fn verify_file_chunks_parallel(
    target_path: &Path,
    manifest: &FileManifestEntry,
    only_offsets: Option<&[u64]>,
) -> Result<Vec<ChunkEntry>> {
    verify_file_chunks_with_progress(target_path, manifest, only_offsets, |_, _| {})
}

pub fn verify_file_chunks_with_progress<P>(
    target_path: &Path,
    manifest: &FileManifestEntry,
    only_offsets: Option<&[u64]>,
    on_progress: P,
) -> Result<Vec<ChunkEntry>>
where
    P: Fn(u64, u64) + Sync,
{
    let file = Arc::new(File::open(target_path)?);
    let file_len = file.metadata()?.len();
    if file_len != manifest.total_size {
        anyhow::bail!(
            "File size mismatch for {}: expected {} bytes, got {} bytes",
            manifest.filename,
            manifest.total_size,
            file_len
        );
    }

    let mut chunks_to_check: Vec<&ChunkEntry> = if let Some(offsets) = only_offsets {
        let set: HashSet<u64> = offsets.iter().copied().collect();
        manifest
            .chunks
            .iter()
            .filter(|c| set.contains(&c.offset))
            .collect()
    } else {
        manifest.chunks.iter().collect()
    };
    // Sort by offset so disk reads are sequential instead of random seeks.
    chunks_to_check.sort_unstable_by_key(|c| c.offset);

    let total_bytes: u64 = chunks_to_check
        .iter()
        .map(|c| c.uncompressed_len)
        .sum::<u64>()
        .max(1);
    let verified_bytes = Arc::new(AtomicU64::new(0));
    let last_emit = Mutex::new(Instant::now() - Duration::from_secs(1));

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(verify_thread_count())
        .build()?;

    let bad_chunks: Vec<ChunkEntry> = pool.install(|| {
        chunks_to_check
            .into_par_iter()
            .filter_map(|chunk| {
                let mut buf = vec![0u8; chunk.uncompressed_len as usize];
                let bad = if read_exact_at(&file, &mut buf, chunk.offset).is_err() {
                    true
                } else {
                    let digest = Sha1::digest(&buf);
                    let got_hex = hex::encode(digest);
                    !got_hex.eq_ignore_ascii_case(&chunk.sha1)
                };
                let done = verified_bytes.fetch_add(chunk.uncompressed_len, Ordering::Relaxed)
                    + chunk.uncompressed_len;
                if done >= total_bytes {
                    on_progress(total_bytes, total_bytes);
                } else if let Ok(mut guard) = last_emit.try_lock() {
                    if guard.elapsed() >= Duration::from_millis(120) {
                        *guard = Instant::now();
                        on_progress(done, total_bytes);
                    }
                }
                if bad {
                    Some(chunk.clone())
                } else {
                    None
                }
            })
            .collect()
    });

    Ok(bad_chunks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::planner::build_file_plan;
    use tempfile::tempdir;

    fn make_chunk(data: &[u8], offset: u64) -> ChunkEntry {
        ChunkEntry {
            sha1: hex::encode(Sha1::digest(data)),
            offset,
            uncompressed_len: data.len() as u64,
            compressed_len: (data.len() / 2) as u64,
        }
    }

    #[test]
    fn streamed_disk_spill_with_zero_ram_budget_and_wal_fingerprint_guard() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("swap.ucas");
        let chunk_a: Vec<u8> = (0..65536).map(|i| (i % 251) as u8).collect();
        let chunk_b: Vec<u8> = (0..65536).map(|i| ((i * 7) % 239) as u8).collect();
        let mut initial = chunk_a.clone();
        initial.extend_from_slice(&chunk_b);
        std::fs::write(&target, &initial).unwrap();

        let old_m = FileManifestEntry {
            filename: "swap.ucas".into(),
            total_size: 131072,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: vec![make_chunk(&chunk_a, 0), make_chunk(&chunk_b, 65536)],
        };
        let new_m = FileManifestEntry {
            filename: "swap.ucas".into(),
            total_size: 131072,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: vec![make_chunk(&chunk_b, 0), make_chunk(&chunk_a, 65536)],
        };

        let plan = build_file_plan(Some(&old_m), &new_m, 0, 16);
        let cfg = ExecutionConfig {
            io_window_bytes: 16384,
            ram_budget_bytes: 0, // force streamed disk spill
            enable_wal: true,
            simulate_crash_after_op: Some(1),
        };
        assert!(execute_file_plan(&target, &plan, "filehash_v2", &cfg, |_| Ok(vec![]), |_, _| {}).is_err());

        // Mismatched fingerprint on resume must be rejected
        let wrong_cfg = ExecutionConfig { simulate_crash_after_op: None, ..cfg.clone() };
        assert!(execute_file_plan(&target, &plan, "DIFFERENT_BUILD", &wrong_cfg, |_| Ok(vec![]), |_, _| {}).is_err());

        // Matching fingerprint resumes cleanly from streamed disk spill
        execute_file_plan(&target, &plan, "filehash_v2", &wrong_cfg, |_| Ok(vec![]), |_, _| {}).unwrap();
        assert!(verify_file_chunks_parallel(&target, &new_m, None).unwrap().is_empty());
        assert_eq!(
            verify_file_precondition(&target, Some(&old_m), &new_m, true).unwrap(),
            FilePrecheck::AlreadyUpToDate
        );
    }

    #[test]
    fn self_overlapping_left_and_right_shifts_plus_precheck_mismatch() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("shift.ucas");
        let c0: Vec<u8> = vec![0x11; 32768];
        let c1: Vec<u8> = vec![0x22; 32768];
        let c2: Vec<u8> = vec![0x33; 32768];
        let mut init = c0.clone();
        init.extend_from_slice(&c1);
        init.extend_from_slice(&c2);
        std::fs::write(&target, &init).unwrap();

        let old_m = FileManifestEntry {
            filename: "shift.ucas".into(),
            total_size: 98304,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: vec![make_chunk(&c0, 0), make_chunk(&c1, 32768), make_chunk(&c2, 65536)],
        };
        let c_new: Vec<u8> = vec![0x44; 32768];
        let new_m = FileManifestEntry {
            filename: "shift.ucas".into(),
            total_size: 131072,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: vec![
                make_chunk(&c_new, 0),
                make_chunk(&c0, 32768),
                make_chunk(&c1, 65536),
                make_chunk(&c2, 98304),
            ],
        };

        let plan = build_file_plan(Some(&old_m), &new_m, 1024 * 1024, 16);
        let cfg = ExecutionConfig {
            io_window_bytes: 8192,
            ram_budget_bytes: 1024 * 1024,
            enable_wal: true,
            simulate_crash_after_op: None,
        };
        execute_file_plan(&target, &plan, "", &cfg, |_| Ok(c_new.clone()), |_, _| {}).unwrap();
        assert!(verify_file_chunks_parallel(&target, &new_m, None).unwrap().is_empty());

        // Precheck rejects running old_m->new_m again now that disk has new_m? No, it returns AlreadyUpToDate!
        assert_eq!(
            verify_file_precondition(&target, Some(&old_m), &new_m, true).unwrap(),
            FilePrecheck::AlreadyUpToDate
        );

        // Corrupting disk size triggers MismatchedSource
        std::fs::write(&target, vec![0u8; 500]).unwrap();
        assert!(matches!(
            verify_file_precondition(&target, Some(&old_m), &new_m, true).unwrap(),
            FilePrecheck::MismatchedSource(_)
        ));
    }

    #[test]
    fn fast_verify_selects_moved_extent_boundaries_and_catches_corruption() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("big.ucas");
        let chunk_sz = 1024 * 1024usize;
        let num_chunks = 68usize; // > 64 MB threshold so fast-verify subset runs
        let mut raw = Vec::with_capacity(num_chunks * chunk_sz);
        let mut old_chunks = Vec::with_capacity(num_chunks);
        for i in 0..num_chunks {
            let buf = vec![(i % 250) as u8; chunk_sz];
            old_chunks.push(make_chunk(&buf, (i * chunk_sz) as u64));
            raw.extend_from_slice(&buf);
        }
        std::fs::write(&target, &raw).unwrap();

        let old_m = FileManifestEntry {
            filename: "big.ucas".into(),
            total_size: raw.len() as u64,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: old_chunks.clone(),
        };

        // Insert 1 new chunk at offset 0 and keep first 67 old chunks shifted right
        let dl_buf = vec![0xEE; chunk_sz];
        let mut new_chunks = vec![make_chunk(&dl_buf, 0)];
        for (idx, oc) in old_chunks[..num_chunks - 1].iter().enumerate() {
            new_chunks.push(ChunkEntry {
                sha1: oc.sha1.clone(),
                offset: ((idx + 1) * chunk_sz) as u64,
                uncompressed_len: chunk_sz as u64,
                compressed_len: (chunk_sz / 2) as u64,
            });
        }
        let new_m = FileManifestEntry {
            filename: "big.ucas".into(),
            total_size: (num_chunks * chunk_sz) as u64,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: new_chunks,
        };

        let plan = build_file_plan(Some(&old_m), &new_m, 64 * 1024 * 1024, 32);
        let cfg = ExecutionConfig {
            io_window_bytes: 8 * 1024 * 1024,
            ram_budget_bytes: 64 * 1024 * 1024,
            enable_wal: true,
            simulate_crash_after_op: None,
        };
        execute_file_plan(&target, &plan, "", &cfg, |_| Ok(dl_buf.clone()), |_, _| {}).unwrap();

        let offsets = select_fast_verify_offsets(&plan, &new_m).expect("expected subset over 64MB");
        assert!(offsets.contains(&0));
        assert!(offsets.contains(&(chunk_sz as u64)));
        assert!(offsets.contains(&(((num_chunks - 1) * chunk_sz) as u64)));
        assert!(verify_file_chunks_parallel(&target, &new_m, Some(&offsets)).unwrap().is_empty());

        // Corrupt a byte at the tail of the shifted extent and prove fast-verify catches it
        let f = OpenOptions::new().write(true).open(&target).unwrap();
        write_all_at(&f, b"\xFF", ((num_chunks - 1) * chunk_sz + 128) as u64).unwrap();
        let bad = verify_file_chunks_parallel(&target, &new_m, Some(&offsets)).unwrap();
        assert_eq!(bad.len(), 1);
    }

    #[test]
    fn precheck_samples_differing_chunks_for_same_size_file_and_emits_flush_status() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("same_size.ucas");
        let chunk_sz = 4096usize;
        let num_chunks = 200usize;
        let mut raw = Vec::with_capacity(num_chunks * chunk_sz);
        let mut old_chunks = Vec::with_capacity(num_chunks);
        for i in 0..num_chunks {
            let buf = vec![(i % 251) as u8; chunk_sz];
            old_chunks.push(make_chunk(&buf, (i * chunk_sz) as u64));
            raw.extend_from_slice(&buf);
        }
        std::fs::write(&target, &raw).unwrap();

        let old_m = FileManifestEntry {
            filename: "same_size.ucas".into(),
            total_size: raw.len() as u64,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: old_chunks.clone(),
        };

        // Only chunk #77 changes (not on the 12 evenly spaced sample indices!), same total size.
        let new_chunk_data = vec![0xAB; chunk_sz];
        let mut new_chunks = old_chunks;
        new_chunks[77] = make_chunk(&new_chunk_data, (77 * chunk_sz) as u64);
        let new_m = FileManifestEntry {
            filename: "same_size.ucas".into(),
            total_size: raw.len() as u64,
            flags: 0,
            sha1: String::new(),
            link_target: None,
            chunks: new_chunks,
        };

        let sampled = select_precheck_sample_indices(Some(&old_m), &new_m);
        assert!(
            sampled.contains(&77),
            "precheck must prioritize differing chunk #77"
        );
        assert_eq!(
            verify_file_precondition(&target, Some(&old_m), &new_m, true).unwrap(),
            FilePrecheck::ReadyToPatch
        );

        let plan = build_file_plan(Some(&old_m), &new_m, 1024 * 1024, 16);
        let cfg = ExecutionConfig {
            io_window_bytes: 16384,
            ram_budget_bytes: 1024 * 1024,
            enable_wal: false,
            simulate_crash_after_op: None,
        };
        let mut statuses: Vec<String> = Vec::new();
        execute_file_plan_with_updates(
            &target,
            &plan,
            "",
            &cfg,
            |_| Ok(new_chunk_data.clone()),
            |u| {
                if let ExecutionUpdate::Status(s) = u {
                    statuses.push(s.to_string());
                }
            },
        )
        .unwrap();
        assert!(statuses.iter().any(|s| s.contains("Flushing")));
        assert_eq!(
            verify_file_precondition(&target, Some(&old_m), &new_m, true).unwrap(),
            FilePrecheck::AlreadyUpToDate
        );
    }

    #[cfg(windows)]
    #[test]
    fn vdf_library_dedup_key_normalizes_case_and_slashes() {
        let a = crate::engine::steam::normalize_path_key(Path::new(r"D:\SteamLibrary/"));
        let b = crate::engine::steam::normalize_path_key(Path::new(r"d:/steamlibrary"));
        assert_eq!(a, b);
    }

    #[test]
    fn unix_root_and_mount_prefix_boundaries_match_accurately() {
        use crate::engine::steam::path_matches_mount;
        #[cfg(not(windows))]
        {
            assert_eq!(crate::engine::steam::normalize_path_key(Path::new("/")), "/");
            assert!(path_matches_mount("/home/user/.local/share/Steam", "/"));
            assert!(path_matches_mount("/mnt/game/ark", "/mnt/game"));
            assert!(!path_matches_mount("/mnt/games2/ark", "/mnt/game"));
            assert!(path_matches_mount("/mnt/game", "/mnt/game"));
        }
        #[cfg(windows)]
        {
            assert!(path_matches_mount(r"c:\games\ark", "c:"));
            assert!(path_matches_mount(r"d:\steam\common", r"d:\steam"));
            assert!(!path_matches_mount(r"d:\steam2\common", r"d:\steam"));
        }
    }
}
