use serde::{Deserialize, Serialize};

pub const DEPOT_FILE_FLAG_EXECUTABLE: u32 = 32;
pub const DEPOT_FILE_FLAG_DIRECTORY: u32 = 64;
pub const DEPOT_FILE_FLAG_SYMLINK: u32 = 512;

/// A single ~1 MB chunk from a Steam depot manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkEntry {
    /// Hex-encoded 20-byte SHA-1 hash of the uncompressed chunk.
    pub sha1: String,
    /// Byte offset inside the target file.
    pub offset: u64,
    /// Uncompressed length in bytes.
    pub uncompressed_len: u64,
    /// Compressed length on Steam CDN (for download size estimation).
    pub compressed_len: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileManifestEntry {
    /// Relative path inside the game install directory (forward slashes).
    pub filename: String,
    pub total_size: u64,
    pub flags: u32,
    pub sha1: String,
    #[serde(default)]
    pub link_target: Option<String>,
    pub chunks: Vec<ChunkEntry>,
}

impl FileManifestEntry {
    #[inline]
    pub fn is_executable(&self) -> bool {
        (self.flags & DEPOT_FILE_FLAG_EXECUTABLE) != 0
    }

    #[inline]
    pub fn is_directory(&self) -> bool {
        (self.flags & DEPOT_FILE_FLAG_DIRECTORY) != 0
    }

    #[inline]
    pub fn is_symlink(&self) -> bool {
        (self.flags & DEPOT_FILE_FLAG_SYMLINK) != 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepotManifestDto {
    pub depot_id: u32,
    pub manifest_id: String,
    pub files: Vec<FileManifestEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepotDiffInput {
    pub depot_id: u32,
    #[serde(default)]
    pub key_app_id: Option<u32>,
    #[serde(default)]
    pub old_manifest_missing: bool,
    pub old_manifest: Option<DepotManifestDto>,
    pub new_manifest: DepotManifestDto,
}

/// Visual block-map bucket for the UI.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlockState {
    Unchanged,
    Shifted,
    Downloaded,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Modified,
    Added,
    Deleted,
    Truncated,
    Repair,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDryRunReport {
    pub filename: String,
    pub status: FileChangeKind,
    pub old_size: u64,
    pub new_size: u64,
    pub unchanged_bytes: u64,
    pub shift_bytes: u64,
    pub download_bytes_compressed: u64,
    pub download_bytes_uncompressed: u64,
    pub extent_count: usize,
    pub raw_move_chunk_count: usize,
    pub cycle_spills: usize,
    pub ram_scratch_peak_bytes: u64,
    pub disk_spill_bytes: u64,
    pub block_map: Vec<BlockState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchDryRunReport {
    pub app_id: u32,
    pub old_build_id: String,
    pub new_build_id: String,
    pub total_download_compressed: u64,
    pub total_download_uncompressed: u64,
    pub total_shift_bytes: u64,
    pub total_unchanged_bytes: u64,
    pub steam_traditional_staging_bytes: u64,
    pub patchforge_peak_extra_disk_bytes: u64,
    pub ram_scratch_peak_bytes: u64,
    pub deleted_file_count: usize,
    pub added_file_count: usize,
    pub modified_file_count: usize,
    pub net_size_delta_bytes: i64,
    pub target_drive_free_bytes: u64,
    pub cache_drive_free_bytes: u64,
    pub warnings: Vec<String>,
    pub files: Vec<FileDryRunReport>,
}
