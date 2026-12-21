use crate::engine::planner::PatchOp;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

const WAL_MAGIC_V2: &[u8; 8] = b"PFORGE02";
const WAL_MAGIC_V1: &[u8; 8] = b"PFORGE01";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalState {
    pub target_file: String,
    pub plan_fingerprint: String,
    pub new_size: u64,
    pub io_window_bytes: usize,
    pub ops: Vec<PatchOp>,
    /// Index of the next op to execute (all ops `< next_op_index` are committed).
    pub next_op_index: usize,
    /// Monotonic counter used to alternate double-buffered redo window files (`.wal.win.0`/`.1`).
    pub window_seq: u64,
    /// If we crashed mid-window inside a `PatchOp::Copy`, this stores the exact
    /// pending window redo record so we can replay it atomically on recovery.
    pub pending_window: Option<PendingWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingWindow {
    pub op_index: usize,
    pub dst_offset: u64,
    pub bytes_completed_after_this: u64,
    pub data_len: usize,
    pub win_slot: u8,
    pub payload_sha1: [u8; 20],
}

/// Rename with short retry backoff for Windows Defender / indexer transient sharing locks.
pub fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..10 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let raw = e.raw_os_error();
                let retryable = e.kind() == std::io::ErrorKind::PermissionDenied
                    || matches!(raw, Some(5) | Some(32));
                if !retryable || attempt == 9 {
                    return Err(e);
                }
                last_err = Some(e);
                thread::sleep(Duration::from_millis(25 * (attempt as u64 + 1)));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

/// Crash-safe double-buffered micro-journal.
/// Stores metadata in `<file>.patchforge.wal`, alternates redo-window payloads across
/// `<file>.patchforge.wal.win.0` / `.1` with SHA-1 verification, and streams oversized cycle spills
/// into `<file>.patchforge.spills/`.
pub struct PatchWal {
    meta_path: PathBuf,
    win_path_0: PathBuf,
    win_path_1: PathBuf,
    legacy_win_path: PathBuf,
    spill_dir: PathBuf,
    pub state: WalState,
}

impl PatchWal {
    pub fn wal_path_for(target: &Path) -> PathBuf {
        let mut s = target.as_os_str().to_os_string();
        s.push(".patchforge.wal");
        PathBuf::from(s)
    }

    fn win_slot_path_for(target: &Path, slot: u8) -> PathBuf {
        let mut s = target.as_os_str().to_os_string();
        s.push(format!(".patchforge.wal.win.{}", slot & 1));
        PathBuf::from(s)
    }

    fn legacy_win_path_for(target: &Path) -> PathBuf {
        let mut s = target.as_os_str().to_os_string();
        s.push(".patchforge.wal.win");
        PathBuf::from(s)
    }

    fn spill_dir_for(target: &Path) -> PathBuf {
        let mut s = target.as_os_str().to_os_string();
        s.push(".patchforge.spills");
        PathBuf::from(s)
    }

    fn slot_path(&self, slot: u8) -> &Path {
        if (slot & 1) == 0 {
            &self.win_path_0
        } else {
            &self.win_path_1
        }
    }

    pub fn spill_file_path(&self, spill_id: usize) -> PathBuf {
        self.spill_dir.join(format!("spill_{}.bin", spill_id))
    }

    pub fn spill_dir(&self) -> &Path {
        &self.spill_dir
    }

    pub fn create(
        target: &Path,
        plan_fingerprint: String,
        new_size: u64,
        io_window_bytes: usize,
        ops: Vec<PatchOp>,
    ) -> Result<Self> {
        let meta_path = Self::wal_path_for(target);
        let win_path_0 = Self::win_slot_path_for(target, 0);
        let win_path_1 = Self::win_slot_path_for(target, 1);
        let legacy_win_path = Self::legacy_win_path_for(target);
        let spill_dir = Self::spill_dir_for(target);

        let state = WalState {
            target_file: target.to_string_lossy().to_string(),
            plan_fingerprint,
            new_size,
            io_window_bytes,
            ops,
            next_op_index: 0,
            window_seq: 0,
            pending_window: None,
        };

        let wal = Self {
            meta_path,
            win_path_0,
            win_path_1,
            legacy_win_path,
            spill_dir,
            state,
        };
        wal.flush_meta()?;
        Ok(wal)
    }

    pub fn open_existing(target: &Path) -> Result<Option<Self>> {
        let meta_path = Self::wal_path_for(target);
        if !meta_path.exists() {
            return Ok(None);
        }
        let mut f = File::open(&meta_path)?;
        let mut magic = [0u8; 8];
        f.read_exact(&mut magic)?;
        if &magic == WAL_MAGIC_V1 {
            anyhow::bail!(
                "Found legacy v0.x WAL journal in {:?} that cannot be safely resumed across v1.0. Please run Steam Verify Integrity for this game.",
                meta_path
            );
        }
        if &magic != WAL_MAGIC_V2 {
            anyhow::bail!("Corrupted WAL magic header in {:?}", meta_path);
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        let state: WalState = bincode::deserialize(&buf)?;

        Ok(Some(Self {
            meta_path,
            win_path_0: Self::win_slot_path_for(target, 0),
            win_path_1: Self::win_slot_path_for(target, 1),
            legacy_win_path: Self::legacy_win_path_for(target),
            spill_dir: Self::spill_dir_for(target),
            state,
        }))
    }

    /// Persist the active window payload into the INACTIVE slot (double-buffered) and record
    /// its SHA-1 BEFORE overwriting the target file. Previous slot remains intact until `flush_meta`.
    pub fn record_pending_window(
        &mut self,
        op_index: usize,
        dst_offset: u64,
        bytes_completed_after_this: u64,
        payload: &[u8],
    ) -> Result<()> {
        let next_seq = self.state.window_seq.wrapping_add(1);
        let win_slot = (next_seq & 1) as u8;
        let path = self.slot_path(win_slot).to_path_buf();

        let mut wf = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)?;
        wf.write_all(payload)?;
        wf.sync_data()?;

        let digest: [u8; 20] = Sha1::digest(payload).into();
        self.state.window_seq = next_seq;
        self.state.pending_window = Some(PendingWindow {
            op_index,
            dst_offset,
            bytes_completed_after_this,
            data_len: payload.len(),
            win_slot,
            payload_sha1: digest,
        });
        self.flush_meta()
    }

    pub fn read_pending_window_payload(&self, pw: &PendingWindow) -> Result<Vec<u8>> {
        let path = self.slot_path(pw.win_slot);
        let mut wf = File::open(path)
            .with_context(|| format!("Missing WAL redo window {:?}", path))?;
        wf.seek(SeekFrom::Start(0))?;
        let mut buf = vec![0u8; pw.data_len];
        wf.read_exact(&mut buf)?;

        let actual: [u8; 20] = Sha1::digest(&buf).into();
        if actual != pw.payload_sha1 {
            anyhow::bail!(
                "WAL redo window checksum mismatch in {:?} (expected {}, got {}). File may have been modified externally; run Steam Verify Integrity.",
                path,
                hex::encode(pw.payload_sha1),
                hex::encode(actual)
            );
        }
        Ok(buf)
    }

    pub fn clear_pending_window(&mut self) -> Result<()> {
        self.state.pending_window = None;
        self.flush_meta()
    }

    pub fn mark_op_committed(&mut self, next_op_index: usize) -> Result<()> {
        self.state.next_op_index = next_op_index;
        self.state.pending_window = None;
        self.flush_meta()
    }

    pub fn ensure_spill_dir(&self) -> Result<()> {
        fs::create_dir_all(&self.spill_dir)?;
        Ok(())
    }

    pub fn remove_disk_spill(&self, spill_id: usize) {
        let p = self.spill_file_path(spill_id);
        let _ = fs::remove_file(p);
    }

    fn flush_meta(&self) -> Result<()> {
        let tmp = self.meta_path.with_extension("wal.tmp");
        let encoded = bincode::serialize(&self.state)?;
        {
            let mut f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp)?;
            f.write_all(WAL_MAGIC_V2)?;
            f.write_all(&encoded)?;
            f.sync_all()?;
        }
        rename_with_retry(&tmp, &self.meta_path)?;
        Ok(())
    }

    /// Remove all WAL artifacts cleanly once the file patch is verified.
    pub fn cleanup(self) {
        let _ = fs::remove_file(&self.meta_path);
        let _ = fs::remove_file(&self.win_path_0);
        let _ = fs::remove_file(&self.win_path_1);
        let _ = fs::remove_file(&self.legacy_win_path);
        let _ = fs::remove_dir_all(&self.spill_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn double_buffered_window_and_sha1_verification() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("game.ucas");
        fs::write(&target, b"dummy").unwrap();

        let mut wal = PatchWal::create(&target, "fp_abc".into(), 100, 64, vec![]).unwrap();
        wal.record_pending_window(0, 10, 32, b"window-payload-1").unwrap();
        let pw1 = wal.state.pending_window.clone().unwrap();
        assert_eq!(pw1.win_slot, 1);
        assert_eq!(
            wal.read_pending_window_payload(&pw1).unwrap(),
            b"window-payload-1"
        );

        wal.record_pending_window(0, 42, 64, b"window-payload-2").unwrap();
        let pw2 = wal.state.pending_window.clone().unwrap();
        assert_eq!(pw2.win_slot, 0);

        // Corrupt slot 0 externally -> SHA-1 verification must reject it
        fs::write(PatchWal::win_slot_path_for(&target, 0), b"CORRUPTED-BYTES!").unwrap();
        assert!(wal.read_pending_window_payload(&pw2).is_err());

        // Legacy v1 magic must fail with clear message rather than bincode panic
        let mut legacy = Vec::from(*WAL_MAGIC_V1);
        legacy.extend_from_slice(b"junk");
        fs::write(PatchWal::wal_path_for(&target), legacy).unwrap();
        let err = PatchWal::open_existing(&target).err().unwrap().to_string();
        assert!(err.contains("legacy v0.x WAL"));
    }
}
