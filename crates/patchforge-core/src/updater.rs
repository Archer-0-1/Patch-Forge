use crate::patcher::is_patching;
use crate::sidecar::kill_pid;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(windows)]
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

pub const GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/Archer-0-1/Patch-Forge/releases/latest";
const REPO_PREFIX_GITHUB: &str = "/Archer-0-1/Patch-Forge/";
const REPO_PREFIX_API: &str = "/repos/Archer-0-1/Patch-Forge/";
const MAX_METADATA_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PACKAGE_BYTES: u64 = 250 * 1024 * 1024;
const MIN_PACKAGE_BYTES: u64 = 1024 * 1024;

static IS_UPDATING: AtomicBool = AtomicBool::new(false);
static CANCEL_UPDATE: AtomicBool = AtomicBool::new(false);
static ACTIVE_DOWNLOAD_PID: Mutex<Option<u32>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallKind {
    Nsis,
    Portable,
    AppImage,
    LinuxPortable,
    LinuxPackage,
}

impl InstallKind {
    pub fn as_str(self) -> &'static str {
        match self {
            InstallKind::Nsis => "nsis",
            InstallKind::Portable => "portable",
            InstallKind::AppImage => "appimage",
            InstallKind::LinuxPortable => "linux_portable",
            InstallKind::LinuxPackage => "linux_package",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgressEvent {
    pub phase: String,
    pub message: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateLaunchResult {
    pub version: String,
    pub install_kind: InstallKind,
    pub asset_name: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseCheckSummary {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub install_kind: InstallKind,
    pub auto_update_asset: Option<String>,
    pub auto_update_supported: bool,
    pub published_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubAssetDto {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseDto {
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAssetDto>,
}

#[derive(Debug, Serialize)]
struct UpdateJobConfig {
    mode: String,
    pid: u32,
    install_dir: String,
    exe_path: String,
    sidecar_path: String,
    cli_path: Option<String>,
    payload_path: String,
    staged_exe_path: Option<String>,
    staged_sidecar_path: Option<String>,
    staged_cli_path: Option<String>,
    staging_dir: String,
    log_path: String,
    error_notice_path: String,
    target_version: String,
    relaunch: bool,
}

struct UpdateSessionGuard;

impl UpdateSessionGuard {
    fn try_acquire() -> Result<Self, String> {
        if IS_UPDATING
            .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
            .is_err()
        {
            return Err("An app update is already in progress.".to_string());
        }
        CANCEL_UPDATE.store(false, AtomicOrdering::SeqCst);
        Ok(Self)
    }
}

impl Drop for UpdateSessionGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
            *guard = None;
        }
        IS_UPDATING.store(false, AtomicOrdering::SeqCst);
    }
}

pub fn is_updating() -> bool {
    IS_UPDATING.load(AtomicOrdering::SeqCst)
}

pub fn cancel_active_update() {
    CANCEL_UPDATE.store(true, AtomicOrdering::SeqCst);
    if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
        if let Some(pid) = guard.take() {
            kill_pid(pid);
        }
    }
}

#[cfg(not(windows))]
fn is_system_bin_dir(dir: &Path) -> bool {
    let s = dir.to_string_lossy();
    matches!(
        s.trim_end_matches('/'),
        "/usr/bin" | "/bin" | "/usr/local/bin" | "/opt/patchforge" | "/usr/lib/patchforge"
    )
}

pub fn detect_install_kind_for_dir_and_env(exe_dir: &Path, appimage_env: Option<&str>) -> InstallKind {
    #[cfg(windows)]
    {
        let _ = appimage_env;
        if exe_dir.join("uninstall.exe").is_file() {
            InstallKind::Nsis
        } else {
            InstallKind::Portable
        }
    }
    #[cfg(not(windows))]
    {
        if appimage_env
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
        {
            return InstallKind::AppImage;
        }
        let has_sibling_sidecar = exe_dir.join("SteamSidecar").is_file()
            || exe_dir.join("SteamSidecar-x86_64-unknown-linux-gnu").is_file();
        if has_sibling_sidecar && !is_system_bin_dir(exe_dir) && test_dir_writable(exe_dir).is_ok() {
            InstallKind::LinuxPortable
        } else {
            InstallKind::LinuxPackage
        }
    }
}

pub fn resolve_portable_gui_exe_path(install_dir: &Path, current_exe: &Path) -> Option<PathBuf> {
    let is_cli = current_exe
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.to_ascii_lowercase().starts_with("patchforge-cli"))
        .unwrap_or(false);
    if !is_cli {
        return Some(current_exe.to_path_buf());
    }
    #[cfg(windows)]
    let candidates = ["PatchForge.exe", "patchforge.exe"];
    #[cfg(not(windows))]
    let candidates = ["patchforge", "PatchForge"];
    candidates
        .iter()
        .map(|name| install_dir.join(name))
        .find(|p| p.is_file())
}

pub fn detect_install_kind_for_dir(exe_dir: &Path) -> InstallKind {
    let appimage_env = std::env::var("APPIMAGE").ok();
    detect_install_kind_for_dir_and_env(exe_dir, appimage_env.as_deref())
}

pub fn detect_install_kind() -> InstallKind {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(detect_install_kind_for_dir))
        .unwrap_or(if cfg!(windows) {
            InstallKind::Portable
        } else {
            InstallKind::LinuxPackage
        })
}

fn updates_root_dir() -> PathBuf {
    let base = crate::config::app_data_dir().join("updates");
    let _ = std::fs::create_dir_all(&base);
    base
}

fn update_log_path() -> PathBuf {
    crate::config::app_data_dir().join("update.log")
}

fn last_error_notice_path() -> PathBuf {
    updates_root_dir().join("last-update-error.txt")
}

pub fn take_last_update_error() -> Option<String> {
    let p = last_error_notice_path();
    let text = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn strip_verbatim_prefix(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        if !stripped.to_ascii_uppercase().starts_with("UNC\\") {
            return PathBuf::from(stripped);
        }
    }
    p.to_path_buf()
}

pub fn cleanup_stale_staging_dirs_in(root: &Path, current_pid: u32) {
    if is_updating() {
        return;
    }
    let active_prefix = format!("staging-{}-", current_pid);
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() && name.starts_with("staging-") && !name.starts_with(&active_prefix) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

pub fn cleanup_stale_staging_dirs() {
    let root = updates_root_dir();
    cleanup_stale_staging_dirs_in(&root, std::process::id());
    let log_path = update_log_path();
    if let Ok(meta) = std::fs::metadata(&log_path) {
        if meta.len() > 64 * 1024 {
            let bak = log_path.with_extension("log.1");
            let _ = std::fs::remove_file(&bak);
            let _ = std::fs::rename(&log_path, &bak);
        }
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 (zero external dependencies)
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0u8; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], chunk: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, word) in w[..16].iter_mut().enumerate() {
            let j = i * 4;
            *word = u32::from_be_bytes([chunk[j], chunk[j + 1], chunk[j + 2], chunk[j + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.block_len > 0 {
            let take = (64 - self.block_len).min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let blk = self.block;
                Self::compress(&mut self.state, &blk);
                self.block_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut blk = [0u8; 64];
            blk.copy_from_slice(&data[..64]);
            Self::compress(&mut self.state, &blk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.block[self.block_len] = 0x80;
        self.block_len += 1;
        if self.block_len > 56 {
            self.block[self.block_len..].fill(0);
            let blk = self.block;
            Self::compress(&mut self.state, &blk);
            self.block_len = 0;
        }
        self.block[self.block_len..56].fill(0);
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let blk = self.block;
        Self::compress(&mut self.state, &blk);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

pub fn sha256_bytes_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("Failed opening file to hash: {}", e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if CANCEL_UPDATE.load(AtomicOrdering::SeqCst) {
            return Err("Update cancelled.".to_string());
        }
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed reading file to hash: {}", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

// ---------------------------------------------------------------------------
// Semver, checksum, and URL validation helpers
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct ParsedSemver {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<Vec<String>>,
}

fn parse_semver(raw: &str) -> Result<ParsedSemver, String> {
    let trimmed = raw.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = without_v.split('+').next().unwrap_or(without_v);
    let (core, pre_raw) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let parse_part = |s: Option<&str>| -> Result<u64, String> {
        let p = s.ok_or_else(|| format!("Invalid version string: {}", raw))?;
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("Invalid version string: {}", raw));
        }
        p.parse::<u64>()
            .map_err(|_| format!("Invalid version string: {}", raw))
    };
    let major = parse_part(parts.next())?;
    let minor = parse_part(parts.next())?;
    let patch = parse_part(parts.next())?;
    if parts.next().is_some() {
        return Err(format!("Invalid version string: {}", raw));
    }
    let pre = match pre_raw {
        Some(p) if !p.is_empty() => {
            let ids: Vec<String> = p.split('.').map(|s| s.to_string()).collect();
            if ids.iter().any(|s| s.is_empty()) {
                return Err(format!("Invalid prerelease tag in version: {}", raw));
            }
            Some(ids)
        }
        Some(_) => return Err(format!("Empty prerelease tag in version: {}", raw)),
        None => None,
    };
    Ok(ParsedSemver {
        major,
        minor,
        patch,
        pre,
    })
}

pub fn compare_semver(a: &str, b: &str) -> Result<Ordering, String> {
    let pa = parse_semver(a)?;
    let pb = parse_semver(b)?;
    let core_ord = (pa.major, pa.minor, pa.patch).cmp(&(pb.major, pb.minor, pb.patch));
    if core_ord != Ordering::Equal {
        return Ok(core_ord);
    }
    match (pa.pre, pb.pre) {
        (None, None) => Ok(Ordering::Equal),
        (None, Some(_)) => Ok(Ordering::Greater),
        (Some(_), None) => Ok(Ordering::Less),
        (Some(pre_a), Some(pre_b)) => {
            for (ia, ib) in pre_a.iter().zip(pre_b.iter()) {
                if ia == ib {
                    continue;
                }
                let a_num = ia.bytes().all(|b| b.is_ascii_digit());
                let b_num = ib.bytes().all(|b| b.is_ascii_digit());
                return Ok(match (a_num, b_num) {
                    (true, true) => {
                        let na = ia.parse::<u128>().unwrap_or(0);
                        let nb = ib.parse::<u128>().unwrap_or(0);
                        na.cmp(&nb)
                    }
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => ia.cmp(ib),
                });
            }
            Ok(pre_a.len().cmp(&pre_b.len()))
        }
    }
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn parse_sha256sums(content: &str, filename: &str) -> Option<String> {
    let cleaned = content.strip_prefix('\u{feff}').unwrap_or(content);
    for line in cleaned.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut split = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
        let hash = split.next()?.trim();
        let rest = split.next()?.trim_start();
        let name = rest.strip_prefix('*').unwrap_or(rest).trim();
        if is_valid_sha256_hex(hash) && name.eq_ignore_ascii_case(filename) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn parse_api_sha256_digest(digest: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = digest.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let hex_part = raw
        .strip_prefix("sha256:")
        .or_else(|| raw.strip_prefix("SHA256:"))
        .ok_or_else(|| format!("Unsupported GitHub asset digest format: {}", raw))?;
    if !is_valid_sha256_hex(hex_part) {
        return Err(format!("Invalid GitHub asset SHA-256 digest: {}", raw));
    }
    Ok(Some(hex_part.to_ascii_lowercase()))
}

pub fn validate_asset_filename(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.chars().any(|c| c.is_control())
    {
        return Err(format!("Unsafe release asset filename: {}", name));
    }
    Ok(())
}

pub fn validate_download_url(url: &str, allow_cdn: bool) -> Result<(), String> {
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Invalid update URL format.".to_string());
    }
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "Update URL must use HTTPS.".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return Err("Blocked update URL with unexpected authority.".to_string());
    }
    let host = authority.to_ascii_lowercase();
    let allowed = if host == "github.com" {
        path.starts_with(REPO_PREFIX_GITHUB)
    } else if host == "api.github.com" {
        path.starts_with(REPO_PREFIX_API)
    } else if allow_cdn
        && (host == "release-assets.githubusercontent.com"
            || host == "objects.githubusercontent.com")
    {
        true
    } else {
        false
    };
    if !allowed {
        return Err(format!(
            "Blocked update URL outside PatchForge GitHub releases: {}",
            host
        ));
    }
    Ok(())
}

pub fn resolve_expected_sha256(
    sums_text: &str,
    asset_name: &str,
    api_digest: Option<&str>,
) -> Result<String, String> {
    let from_sums = parse_sha256sums(sums_text, asset_name).ok_or_else(|| {
        format!(
            "SHA256SUMS.txt does not contain a checksum entry for '{}'. Aborting update for safety.",
            asset_name
        )
    })?;
    if let Some(from_api) = parse_api_sha256_digest(api_digest)? {
        if from_api != from_sums {
            return Err(format!(
                "Checksum mismatch between SHA256SUMS.txt and GitHub asset digest for '{}'.",
                asset_name
            ));
        }
    }
    Ok(from_sums)
}

fn select_asset_for_install<'a>(
    assets: &'a [GitHubAssetDto],
    install_kind: InstallKind,
) -> Result<&'a GitHubAssetDto, String> {
    match install_kind {
        InstallKind::Nsis => assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with("setup.exe"))
            .ok_or_else(|| {
                "Latest GitHub release does not include a Windows setup.exe installer.".to_string()
            }),
        InstallKind::Portable => assets
            .iter()
            .find(|a| {
                a.name
                    .to_ascii_lowercase()
                    .ends_with("-windows-x64-portable.zip")
            })
            .ok_or_else(|| {
                "Latest GitHub release does not include a Windows portable .zip package."
                    .to_string()
            }),
        InstallKind::AppImage => assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".appimage"))
            .ok_or_else(|| {
                "Latest GitHub release does not include a Linux .AppImage package.".to_string()
            }),
        InstallKind::LinuxPortable => assets
            .iter()
            .find(|a| {
                a.name
                    .to_ascii_lowercase()
                    .ends_with("-linux-x64-portable.tar.gz")
            })
            .ok_or_else(|| {
                "Latest GitHub release does not include a Linux portable .tar.gz package."
                    .to_string()
            }),
        InstallKind::LinuxPackage => Err(
            "System package installs (.deb / .rpm) are updated via your package manager or GitHub Releases."
                .to_string(),
        ),
    }
}

pub fn validate_tar_entry_name(name: &str, mode_char: Option<char>) -> Result<(), String> {
    if matches!(mode_char, Some('l') | Some('h') | Some('c') | Some('b')) {
        return Err(format!("Blocked link/device entry in tarball: {}", name));
    }
    if name.is_empty() || name.contains('\0') {
        return Err("Empty or invalid tarball entry.".to_string());
    }
    let norm = name.replace('\\', "/");
    if norm.starts_with('/') {
        return Err(format!("Absolute tarball entry blocked: {}", name));
    }
    let bytes = norm.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("Drive-prefixed tarball entry blocked: {}", name));
    }
    for comp in Path::new(&norm).components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Tar path traversal blocked: {}", name));
            }
        }
    }
    Ok(())
}

fn emit_progress<F: FnMut(UpdateProgressEvent)>(
    on_progress: &mut F,
    phase: &str,
    message: String,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
) {
    let percent = total_bytes
        .filter(|t| *t > 0)
        .map(|t| ((downloaded_bytes as f64 / t as f64) * 100.0).clamp(0.0, 100.0));
    on_progress(UpdateProgressEvent {
        phase: phase.to_string(),
        message,
        downloaded_bytes,
        total_bytes,
        percent,
    });
}

fn test_dir_writable(dir: &Path) -> Result<(), String> {
    let probe = dir.join(format!(".pf-write-test-{}", std::process::id()));
    std::fs::write(&probe, b"ok").map_err(|e| {
        format!(
            "Cannot write to install folder ({}): {}. Download the latest release manually instead.",
            dir.display(),
            e
        )
    })?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

// ---------------------------------------------------------------------------
// HTTPS download: Windows PowerShell/.NET HttpClient | Linux hop-by-hop curl
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn encode_ps_utf16le_base64(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(windows)]
const DOWNLOAD_PS_COMMAND: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Net.Http
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {}
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls13
} catch {}

function Assert-AllowedUri([System.Uri]$Uri, [bool]$AllowCdn) {
    if (-not $Uri -or $Uri.Scheme -ne 'https') { throw 'Blocked non-HTTPS update URL.' }
    if (-not $Uri.IsDefaultPort) { throw 'Blocked update URL with non-default port.' }
    if (-not [string]::IsNullOrEmpty($Uri.UserInfo)) { throw 'Blocked update URL with userinfo.' }
    $h = $Uri.Host.ToLowerInvariant()
    $p = $Uri.AbsolutePath
    $ok = ($h -eq 'github.com' -and $p.StartsWith('/Archer-0-1/Patch-Forge/')) -or
          ($h -eq 'api.github.com' -and $p.StartsWith('/repos/Archer-0-1/Patch-Forge/')) -or
          ($AllowCdn -and ($h -eq 'release-assets.githubusercontent.com' -or $h -eq 'objects.githubusercontent.com'))
    if (-not $ok) { throw "Blocked update URL host: $h" }
}

$url = $env:PF_DL_URL
$outPath = $env:PF_DL_OUT
$ua = $env:PF_DL_UA
$accept = $env:PF_DL_ACCEPT
$maxBytes = [int64]$env:PF_DL_MAX_BYTES
$timeoutSec = [int]$env:PF_DL_TIMEOUT_SEC
if ($timeoutSec -le 0) { $timeoutSec = 300 }

$partPath = "$outPath.part"
$handler = $null
$client = $null
$resp = $null
try {
    $uri = [System.Uri]$url
    Assert-AllowedUri -Uri $uri -AllowCdn $false

    $parent = Split-Path -Parent $outPath
    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    if (Test-Path -LiteralPath $partPath) { Remove-Item -LiteralPath $partPath -Force }

    $handler = New-Object System.Net.Http.HttpClientHandler
    $handler.AllowAutoRedirect = $false
    $client = New-Object System.Net.Http.HttpClient($handler)
    $client.Timeout = [TimeSpan]::FromSeconds($timeoutSec)
    $client.DefaultRequestHeaders.TryAddWithoutValidation('User-Agent', $ua) | Out-Null

    $current = $uri
    for ($hop = 0; $hop -le 8; $hop++) {
        $req = New-Object System.Net.Http.HttpRequestMessage([System.Net.Http.HttpMethod]::Get, $current)
        if ($hop -eq 0 -and $accept) {
            $req.Headers.TryAddWithoutValidation('Accept', $accept) | Out-Null
        }
        $resp = $client.SendAsync($req, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
        $req.Dispose()
        $code = [int]$resp.StatusCode
        if ($code -in 301, 302, 303, 307, 308) {
            $loc = $resp.Headers.Location
            $resp.Dispose()
            $resp = $null
            if (-not $loc) { throw "Redirect HTTP $code missing Location header." }
            $current = if ($loc.IsAbsoluteUri) { $loc } else { New-Object System.Uri($current, $loc) }
            Assert-AllowedUri -Uri $current -AllowCdn $true
            continue
        }
        break
    }

    if (-not $resp) { throw 'Too many redirects while downloading update.' }
    if (-not $resp.IsSuccessStatusCode) { throw "HTTP $([int]$resp.StatusCode) $($resp.ReasonPhrase)" }

    $total = $resp.Content.Headers.ContentLength
    if ($null -ne $total -and $total -gt $maxBytes) {
        throw "Download exceeds maximum allowed size ($total bytes)."
    }

    $inStream = $resp.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
    $outStream = [System.IO.File]::Open($partPath, [System.IO.FileMode]::Create, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
    $buffer = New-Object byte[] 65536
    [int64]$done = 0
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $lastEmit = -1000
    try {
        while (($read = $inStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
            $done += $read
            if ($done -gt $maxBytes) {
                throw "Download exceeded maximum allowed size ($maxBytes bytes)."
            }
            $outStream.Write($buffer, 0, $read)
            $elapsed = $sw.ElapsedMilliseconds
            if ($elapsed - $lastEmit -ge 150) {
                $lastEmit = $elapsed
                $tVal = if ($null -ne $total) { $total } else { -1 }
                [Console]::Out.WriteLine("{`"done`":$done,`"total`":$tVal}")
                [Console]::Out.Flush()
            }
        }
    } finally {
        $outStream.Dispose()
        $inStream.Dispose()
    }
    $tFinal = if ($null -ne $total) { $total } else { $done }
    [Console]::Out.WriteLine("{`"done`":$done,`"total`":$tFinal}")
    [Console]::Out.Flush()

    if (Test-Path -LiteralPath $outPath) { Remove-Item -LiteralPath $outPath -Force }
    Move-Item -LiteralPath $partPath -Destination $outPath -Force
} catch {
    if (Test-Path -LiteralPath $partPath) { Remove-Item -LiteralPath $partPath -Force -ErrorAction SilentlyContinue }
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally {
    if ($resp) { $resp.Dispose() }
    if ($client) { $client.Dispose() }
    if ($handler) { $handler.Dispose() }
}
"#;

#[cfg(windows)]
fn download_with_progress<F>(
    url: &str,
    dest: &Path,
    accept: Option<&str>,
    max_bytes: u64,
    timeout_sec: u32,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, Option<u64>),
{
    validate_download_url(url, false)?;
    if CANCEL_UPDATE.load(AtomicOrdering::SeqCst) {
        return Err("Update cancelled.".to_string());
    }

    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-EncodedCommand",
        &encode_ps_utf16le_base64(DOWNLOAD_PS_COMMAND),
    ])
    .env("PF_DL_URL", url)
    .env("PF_DL_OUT", dest)
    .env("PF_DL_UA", format!("PatchForge/{}", env!("CARGO_PKG_VERSION")))
    .env("PF_DL_MAX_BYTES", max_bytes.to_string())
    .env("PF_DL_TIMEOUT_SEC", timeout_sec.to_string())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .creation_flags(CREATE_NO_WINDOW);
    if let Some(a) = accept {
        cmd.env("PF_DL_ACCEPT", a);
    } else {
        cmd.env_remove("PF_DL_ACCEPT");
    }

    let mut child: Child = cmd
        .spawn()
        .map_err(|e| format!("Failed starting HTTPS downloader: {}", e))?;

    if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
        *guard = Some(child.id());
    }

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Downloader stdout unavailable.".to_string())?;
    let stderr = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(se) = stderr {
            let _ = BufReader::new(se).read_to_string(&mut buf);
        }
        buf
    });

    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if CANCEL_UPDATE.load(AtomicOrdering::SeqCst) {
            let _ = child.kill();
            break;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
            if let Some(done) = v.get("done").and_then(|x| x.as_u64()) {
                let total = v
                    .get("total")
                    .and_then(|x| x.as_i64())
                    .filter(|t| *t > 0)
                    .map(|t| t as u64);
                on_progress(done, total);
            }
        }
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
        *guard = None;
    }

    if CANCEL_UPDATE.load(AtomicOrdering::SeqCst) {
        let _ = std::fs::remove_file(dest);
        let _ = std::fs::remove_file(format!("{}.part", dest.display()));
        return Err("Update cancelled.".to_string());
    }

    if !status.success() {
        let msg = stderr_text.trim();
        return Err(if msg.is_empty() {
            format!("Download failed (exit {:?}).", status.code())
        } else {
            format!("Download failed: {}", msg)
        });
    }

    Ok(())
}

#[cfg(not(windows))]
fn download_with_progress<F>(
    url: &str,
    dest: &Path,
    accept: Option<&str>,
    max_bytes: u64,
    timeout_sec: u32,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, Option<u64>),
{
    let mut current_url = url.to_string();
    validate_download_url(&current_url, false)?;

    let part_path = dest.with_file_name(format!(
        "{}.part",
        dest.file_name().and_then(|n| n.to_str()).unwrap_or("dl")
    ));
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let ua = format!("PatchForge/{}", env!("CARGO_PKG_VERSION"));

    for hop in 0..=8 {
        if CANCEL_UPDATE.load(AtomicOrdering::SeqCst) {
            return Err("Update cancelled.".to_string());
        }

        let mut cmd = Command::new("curl");
        cmd.args([
            "-sS",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--max-redirs",
            "0",
            "--include",
            "--max-time",
            &timeout_sec.to_string(),
            "-A",
            &ua,
        ]);
        if hop == 0 {
            if let Some(a) = accept {
                cmd.args(["-H", &format!("Accept: {}", a)]);
            }
        }
        cmd.arg(&current_url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed starting curl for HTTPS update: {}", e))?;

        if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
            *guard = Some(child.id());
        }

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "curl stdout unavailable.".to_string())?;
        let stderr = child.stderr.take();
        let stderr_handle = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(se) = stderr {
                let _ = BufReader::new(se).read_to_string(&mut buf);
            }
            buf
        });

        let mut reader = BufReader::new(stdout);
        let mut location: Option<String> = None;
        let mut content_length: Option<u64> = None;

        // Parse HTTP headers (handle 100 Continue if present)
        let status_code: u16 = loop {
            let mut first = true;
            let mut current_status: u16 = 0;
            loop {
                let mut line = String::new();
                let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    break;
                }
                if first {
                    first = false;
                    if let Some(code_str) = trimmed.split_whitespace().nth(1) {
                        current_status = code_str.parse::<u16>().unwrap_or(0);
                    }
                } else if let Some((k, v)) = trimmed.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim();
                    if key == "location" {
                        location = Some(val.to_string());
                    } else if key == "content-length" {
                        content_length = val.parse::<u64>().ok();
                    }
                }
            }
            if current_status != 100 {
                break current_status;
            }
            location = None;
            content_length = None;
        };

        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_handle.join();
            if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
                *guard = None;
            }
            let loc = location
                .ok_or_else(|| format!("Redirect HTTP {} missing Location header.", status_code))?;
            let next_url = if loc.starts_with('/') {
                let rest = current_url.strip_prefix("https://").unwrap_or("");
                let host = rest.split('/').next().unwrap_or("");
                format!("https://{}{}", host, loc)
            } else {
                loc
            };
            validate_download_url(&next_url, true)?;
            current_url = next_url;
            continue;
        }

        if !(200..300).contains(&status_code) {
            let _ = child.wait();
            let err_text = stderr_handle.join().unwrap_or_default();
            if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
                *guard = None;
            }
            return Err(if status_code == 0 && !err_text.trim().is_empty() {
                format!("Download failed: {}", err_text.trim())
            } else {
                format!("HTTP {} while downloading update.", status_code)
            });
        }

        if let Some(total) = content_length {
            if total > max_bytes {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stderr_handle.join();
                if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
                    *guard = None;
                }
                return Err(format!(
                    "Download exceeds maximum allowed size ({} bytes).",
                    total
                ));
            }
        }

        let _ = std::fs::remove_file(&part_path);
        let mut out = std::fs::File::create(&part_path).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        let started = std::time::Instant::now();
        let mut last_emit_ms = 0u128;

        loop {
            if CANCEL_UPDATE.load(AtomicOrdering::SeqCst) {
                let _ = child.kill();
                break;
            }
            let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            done = done.saturating_add(n as u64);
            if done > max_bytes {
                let _ = child.kill();
                drop(out);
                let _ = std::fs::remove_file(&part_path);
                let _ = child.wait();
                let _ = stderr_handle.join();
                if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
                    *guard = None;
                }
                return Err(format!(
                    "Download exceeded maximum allowed size ({} bytes).",
                    max_bytes
                ));
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            let now_ms = started.elapsed().as_millis();
            if now_ms.saturating_sub(last_emit_ms) >= 150 {
                last_emit_ms = now_ms;
                on_progress(done, content_length);
            }
        }
        out.flush().map_err(|e| e.to_string())?;
        drop(out);
        on_progress(done, content_length.or(Some(done)));

        let status = child.wait().map_err(|e| e.to_string())?;
        let stderr_text = stderr_handle.join().unwrap_or_default();
        if let Ok(mut guard) = ACTIVE_DOWNLOAD_PID.lock() {
            *guard = None;
        }

        if CANCEL_UPDATE.load(AtomicOrdering::SeqCst) {
            let _ = std::fs::remove_file(&part_path);
            return Err("Update cancelled.".to_string());
        }

        if !status.success() {
            let _ = std::fs::remove_file(&part_path);
            let msg = stderr_text.trim();
            return Err(if msg.is_empty() {
                format!("curl download failed (exit {:?}).", status.code())
            } else {
                format!("curl download failed: {}", msg)
            });
        }

        let _ = std::fs::remove_file(dest);
        std::fs::rename(&part_path, dest).map_err(|e| e.to_string())?;
        return Ok(());
    }

    Err("Too many redirects while downloading update.".to_string())
}

// ---------------------------------------------------------------------------
// Portable archive extraction (Windows ZipFile | Linux Tar-Slip-checked tar)
// ---------------------------------------------------------------------------

#[cfg(windows)]
const EXTRACT_ZIP_PS_COMMAND: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.IO.Compression.FileSystem

$zipPath = $env:PF_ZIP_PATH
$destDir = $env:PF_ZIP_DEST

if (Test-Path -LiteralPath $destDir) { Remove-Item -LiteralPath $destDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $destDir | Out-Null

$rootFull = [System.IO.Path]::GetFullPath($destDir)
if (-not $rootFull.EndsWith([System.IO.Path]::DirectorySeparatorChar)) {
    $rootFull += [System.IO.Path]::DirectorySeparatorChar
}

$archive = $null
try {
    $archive = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
    foreach ($entry in $archive.Entries) {
        $rel = $entry.FullName
        if ([string]::IsNullOrEmpty($rel) -or $rel.Contains([char]0)) { throw 'Unsafe archive entry.' }
        if ($rel.StartsWith('/') -or $rel.StartsWith('\') -or $rel.Contains(':')) {
            throw "Unsafe rooted archive entry: $rel"
        }
        $target = [System.IO.Path]::GetFullPath((Join-Path $destDir $rel))
        if (-not $target.StartsWith($rootFull, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "Archive path traversal blocked: $rel"
        }
        if ([string]::IsNullOrEmpty($entry.Name)) {
            New-Item -ItemType Directory -Force -Path $target | Out-Null
        } else {
            $parent = Split-Path -Parent $target
            if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target, $true)
        }
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally {
    if ($archive) { $archive.Dispose() }
}
"#;

#[cfg(windows)]
fn extract_portable_zip(
    zip_path: &Path,
    dest_dir: &Path,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-EncodedCommand",
            &encode_ps_utf16le_base64(EXTRACT_ZIP_PS_COMMAND),
        ])
        .env("PF_ZIP_PATH", zip_path)
        .env("PF_ZIP_DEST", dest_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed extracting portable update archive: {}", e))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "Failed extracting portable update archive: {}",
            stderr.trim()
        ));
    }

    let entries: Vec<PathBuf> = std::fs::read_dir(dest_dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .collect();

    let find_ci = |target_name: &str| -> Option<PathBuf> {
        entries
            .iter()
            .find(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.eq_ignore_ascii_case(target_name))
                        .unwrap_or(false)
            })
            .cloned()
    };

    let exe = find_ci("PatchForge.exe")
        .ok_or_else(|| "Portable update archive is missing PatchForge.exe.".to_string())?;
    let sidecar = find_ci("SteamSidecar.exe")
        .ok_or_else(|| "Portable update archive is missing SteamSidecar.exe.".to_string())?;
    let cli = find_ci("patchforge-cli.exe");

    if std::fs::metadata(&exe).map(|m| m.len()).unwrap_or(0) < 100 * 1024
        || std::fs::metadata(&sidecar).map(|m| m.len()).unwrap_or(0) < 100 * 1024
    {
        return Err("Extracted update binaries are unexpectedly small.".to_string());
    }

    Ok((exe, sidecar, cli))
}

#[cfg(not(windows))]
fn extract_linux_portable_tarball(
    tarball_path: &Path,
    dest_dir: &Path,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    use std::os::unix::fs::PermissionsExt;

    // Step 1: List with modes to reject symlinks/hardlinks/devices/traversal BEFORE extraction
    let list_out = Command::new("tar")
        .arg("-tvzf")
        .arg(tarball_path)
        .output()
        .map_err(|e| format!("Failed inspecting update tarball with tar: {}", e))?;
    if !list_out.status.success() {
        return Err(format!(
            "Failed reading update tarball: {}",
            String::from_utf8_lossy(&list_out.stderr).trim()
        ));
    }
    let listing = String::from_utf8_lossy(&list_out.stdout);
    for line in listing.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mode_char = trimmed.chars().next();
        // `tar -tvzf` puts the entry name after the 5th whitespace-separated metadata field
        let parts: Vec<&str> = trimmed.splitn(6, char::is_whitespace).collect();
        let raw_name = parts.last().copied().unwrap_or("").trim();
        let entry_name = raw_name.split(" -> ").next().unwrap_or(raw_name).trim();
        validate_tar_entry_name(entry_name, mode_char)?;
    }

    let _ = std::fs::remove_dir_all(dest_dir);
    std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;

    let ext_out = Command::new("tar")
        .arg("-xzf")
        .arg(tarball_path)
        .arg("-C")
        .arg(dest_dir)
        .args(["--no-same-owner", "--no-same-permissions"])
        .output()
        .map_err(|e| format!("Failed extracting update tarball: {}", e))?;
    if !ext_out.status.success() {
        return Err(format!(
            "Failed extracting update tarball: {}",
            String::from_utf8_lossy(&ext_out.stderr).trim()
        ));
    }

    let exe = dest_dir.join("patchforge");
    let sidecar = dest_dir.join("SteamSidecar");
    let cli = dest_dir.join("patchforge-cli");

    if !exe.is_file() {
        return Err("Linux portable archive is missing patchforge binary.".to_string());
    }
    if !sidecar.is_file() {
        return Err("Linux portable archive is missing SteamSidecar binary.".to_string());
    }
    if std::fs::metadata(&exe).map(|m| m.len()).unwrap_or(0) < 100 * 1024
        || std::fs::metadata(&sidecar).map(|m| m.len()).unwrap_or(0) < 100 * 1024
    {
        return Err("Extracted update binaries are unexpectedly small.".to_string());
    }

    for bin in [&exe, &sidecar] {
        let mut p = std::fs::metadata(bin).map_err(|e| e.to_string())?.permissions();
        p.set_mode(0o755);
        let _ = std::fs::set_permissions(bin, p);
    }
    let cli_opt = if cli.is_file() {
        if let Ok(m) = std::fs::metadata(&cli) {
            let mut p = m.permissions();
            p.set_mode(0o755);
            let _ = std::fs::set_permissions(&cli, p);
        }
        Some(cli)
    } else {
        None
    };

    Ok((exe, sidecar, cli_opt))
}

// ---------------------------------------------------------------------------
// Detached restart-and-patch scripts (Windows PS1 | Linux POSIX sh with LF)
// ---------------------------------------------------------------------------

#[cfg(windows)]
const APPLY_UPDATE_PS_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$jobPath = Join-Path $PSScriptRoot 'update-job.json'
$job = [System.IO.File]::ReadAllText($jobPath, $utf8NoBom) | ConvertFrom-Json

function Write-UpdateLog([string]$Msg) {
    $ts = [DateTime]::UtcNow.ToString('yyyy-MM-dd HH:mm:ssZ')
    $parent = Split-Path -Parent $job.log_path
    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    [System.IO.File]::AppendAllText($job.log_path, "[$ts] $Msg`r`n", $utf8NoBom)
}

function Write-ErrorNotice([string]$Msg) {
    $parent = Split-Path -Parent $job.error_notice_path
    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    [System.IO.File]::WriteAllText($job.error_notice_path, $Msg, $utf8NoBom)
}

function Clear-ErrorNotice {
    if (Test-Path -LiteralPath $job.error_notice_path) {
        Remove-Item -LiteralPath $job.error_notice_path -Force -ErrorAction SilentlyContinue
    }
}

function Copy-WithRetry([string]$Src, [string]$Dst) {
    $lastErr = $null
    for ($i = 0; $i -lt 15; $i++) {
        try {
            Copy-Item -LiteralPath $Src -Destination $Dst -Force
            return
        } catch {
            $lastErr = $_
            Start-Sleep -Milliseconds 300
        }
    }
    throw $lastErr
}

function Wait-ParentExit {
    $deadline = [DateTime]::UtcNow.AddSeconds(45)
    while ([DateTime]::UtcNow -lt $deadline) {
        $p = Get-Process -Id ([int]$job.pid) -ErrorAction SilentlyContinue
        if (-not $p) { break }
        Start-Sleep -Milliseconds 200
    }
    Start-Sleep -Milliseconds 400

    $sidecarNorm = [System.IO.Path]::GetFullPath($job.sidecar_path)
    $sidecarDeadline = [DateTime]::UtcNow.AddSeconds(5)
    while ([DateTime]::UtcNow -lt $sidecarDeadline) {
        $running = Get-Process -Name 'SteamSidecar*' -ErrorAction SilentlyContinue | Where-Object {
            try {
                $_.Path -and ([System.IO.Path]::GetFullPath($_.Path) -ieq $sidecarNorm)
            } catch {
                $false
            }
        }
        if (-not $running) { break }
        Start-Sleep -Milliseconds 200
    }
}

function Relaunch-App {
    if (-not $job.relaunch) { return }
    $target = $job.exe_path
    if (-not (Test-Path -LiteralPath $target)) {
        $fallback = Join-Path $job.install_dir 'patchforge.exe'
        if (Test-Path -LiteralPath $fallback) { $target = $fallback }
    }
    if (Test-Path -LiteralPath $target) {
        Start-Process -FilePath $target -WorkingDirectory $job.install_dir | Out-Null
    } else {
        Write-UpdateLog "ERROR: Could not find PatchForge executable to relaunch at $target"
    }
}

try {
    Write-UpdateLog "Starting $($job.mode) update to v$($job.target_version) (waiting for PID $($job.pid))"
    Wait-ParentExit

    if ($job.mode -eq 'nsis') {
        $instDir = $job.install_dir
        if ($instDir.Length -gt 3) { $instDir = $instDir.TrimEnd('\') }
        $argsLine = "/P /UPDATE /D=$instDir"
        Write-UpdateLog "Launching installer: $($job.payload_path) $argsLine"
        $proc = Start-Process -FilePath $job.payload_path -ArgumentList $argsLine -Wait -PassThru
        $code = if ($null -ne $proc) { $proc.ExitCode } else { -1 }
        if ($code -ne 0) {
            $errMsg = "Installer exited with code $code while updating to v$($job.target_version). Download setup.exe manually if this persists."
            Write-UpdateLog "ERROR: $errMsg"
            Write-ErrorNotice $errMsg
        } else {
            Clear-ErrorNotice
            Write-UpdateLog "NSIS update to v$($job.target_version) completed successfully."
        }
    } elseif ($job.mode -eq 'portable') {
        $exeBak = if ($job.exe_path) { "$($job.exe_path).pf-bak" } else { $null }
        $sidecarBak = "$($job.sidecar_path).pf-bak"
        $cliBak = if ($job.cli_path) { "$($job.cli_path).pf-bak" } else { $null }
        $hadExe = ($job.exe_path -and (Test-Path -LiteralPath $job.exe_path))
        $hadSidecar = Test-Path -LiteralPath $job.sidecar_path
        $hadCli = ($job.cli_path -and (Test-Path -LiteralPath $job.cli_path))

        try {
            if ($hadExe -and $exeBak) {
                if (Test-Path -LiteralPath $exeBak) { Remove-Item -LiteralPath $exeBak -Force }
                Copy-Item -LiteralPath $job.exe_path -Destination $exeBak -Force
            }
            if ($hadSidecar) {
                if (Test-Path -LiteralPath $sidecarBak) { Remove-Item -LiteralPath $sidecarBak -Force }
                Copy-Item -LiteralPath $job.sidecar_path -Destination $sidecarBak -Force
            }
            if ($hadCli -and $cliBak) {
                if (Test-Path -LiteralPath $cliBak) { Remove-Item -LiteralPath $cliBak -Force }
                Copy-Item -LiteralPath $job.cli_path -Destination $cliBak -Force
            }

            if ($job.staged_exe_path -and $job.exe_path) {
                Copy-WithRetry -Src $job.staged_exe_path -Dst $job.exe_path
            }
            Copy-WithRetry -Src $job.staged_sidecar_path -Dst $job.sidecar_path
            if ($job.staged_cli_path -and $job.cli_path) {
                Copy-WithRetry -Src $job.staged_cli_path -Dst $job.cli_path
            }

            if ($exeBak -and (Test-Path -LiteralPath $exeBak)) { Remove-Item -LiteralPath $exeBak -Force -ErrorAction SilentlyContinue }
            if (Test-Path -LiteralPath $sidecarBak) { Remove-Item -LiteralPath $sidecarBak -Force -ErrorAction SilentlyContinue }
            if ($cliBak -and (Test-Path -LiteralPath $cliBak)) { Remove-Item -LiteralPath $cliBak -Force -ErrorAction SilentlyContinue }
            Clear-ErrorNotice
            Write-UpdateLog "Portable update to v$($job.target_version) completed successfully."
        } catch {
            $copyErr = $_.Exception.Message
            Write-UpdateLog "ERROR: Portable copy failed ($copyErr). Attempting rollback."
            if ($hadExe -and $exeBak -and $job.exe_path -and (Test-Path -LiteralPath $exeBak)) {
                Copy-Item -LiteralPath $exeBak -Destination $job.exe_path -Force -ErrorAction SilentlyContinue
                Remove-Item -LiteralPath $exeBak -Force -ErrorAction SilentlyContinue
            }
            if ($hadSidecar -and (Test-Path -LiteralPath $sidecarBak)) {
                Copy-Item -LiteralPath $sidecarBak -Destination $job.sidecar_path -Force -ErrorAction SilentlyContinue
                Remove-Item -LiteralPath $sidecarBak -Force -ErrorAction SilentlyContinue
            }
            if ($hadCli -and $cliBak -and (Test-Path -LiteralPath $cliBak)) {
                Copy-Item -LiteralPath $cliBak -Destination $job.cli_path -Force -ErrorAction SilentlyContinue
                Remove-Item -LiteralPath $cliBak -Force -ErrorAction SilentlyContinue
            }
            Write-ErrorNotice "Portable auto-update to v$($job.target_version) failed and rolled back: $copyErr"
        }
    } else {
        throw "Unknown update mode: $($job.mode)"
    }
} catch {
    $msg = "Auto-update to v$($job.target_version) failed: $($_.Exception.Message)"
    Write-UpdateLog "ERROR: $msg"
    Write-ErrorNotice $msg
} finally {
    Relaunch-App
}
"#;

#[cfg(not(windows))]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

#[cfg(not(windows))]
fn build_linux_apply_script(job: &UpdateJobConfig) -> String {
    // Strictly LF line endings for POSIX /bin/sh
    let mut s = String::new();
    s.push_str("#!/bin/sh\n");
    s.push_str("set -eu\n");
    s.push_str(&format!("MODE={}\n", sh_quote(&job.mode)));
    s.push_str(&format!("PARENT_PID={}\n", job.pid));
    s.push_str(&format!("EXE_PATH={}\n", sh_quote(&job.exe_path)));
    s.push_str(&format!("SIDECAR_PATH={}\n", sh_quote(&job.sidecar_path)));
    s.push_str(&format!("CLI_PATH={}\n", sh_quote(job.cli_path.as_deref().unwrap_or(""))));
    s.push_str(&format!("PAYLOAD_PATH={}\n", sh_quote(&job.payload_path)));
    s.push_str(&format!("STAGED_EXE={}\n", sh_quote(job.staged_exe_path.as_deref().unwrap_or(""))));
    s.push_str(&format!("STAGED_SIDECAR={}\n", sh_quote(job.staged_sidecar_path.as_deref().unwrap_or(""))));
    s.push_str(&format!("STAGED_CLI={}\n", sh_quote(job.staged_cli_path.as_deref().unwrap_or(""))));
    s.push_str(&format!("LOG_PATH={}\n", sh_quote(&job.log_path)));
    s.push_str(&format!("ERR_PATH={}\n", sh_quote(&job.error_notice_path)));
    s.push_str(&format!("TARGET_VER={}\n", sh_quote(&job.target_version)));
    s.push_str(&format!("RELAUNCH={}\n", if job.relaunch { "1" } else { "0" }));
    s.push_str(
        "log() { mkdir -p \"$(dirname \"$LOG_PATH\")\"; printf '[%s] %s\\n' \"$(date -u '+%Y-%m-%d %H:%M:%SZ')\" \"$1\" >> \"$LOG_PATH\"; }\n\
err_notice() { mkdir -p \"$(dirname \"$ERR_PATH\")\"; printf '%s\\n' \"$1\" > \"$ERR_PATH\"; }\n\
i=0\n\
while [ \"$i\" -lt 225 ]; do\n\
  if ! kill -0 \"$PARENT_PID\" 2>/dev/null; then break; fi\n\
  sleep 0.2\n\
  i=$((i + 1))\n\
done\n\
sleep 0.4\n\
log \"Starting $MODE update to v$TARGET_VER\"\n\
if [ \"$MODE\" = 'appimage' ]; then\n\
  BAK=\"${EXE_PATH}.pf-bak\"\n\
  rm -f \"$BAK\"\n\
  cp -f \"$EXE_PATH\" \"$BAK\" || true\n\
  chmod 0755 \"$PAYLOAD_PATH\"\n\
  if mv -f \"$PAYLOAD_PATH\" \"$EXE_PATH\"; then\n\
    rm -f \"$BAK\" \"$ERR_PATH\"\n\
    log \"AppImage update to v$TARGET_VER completed.\"\n\
  else\n\
    [ -f \"$BAK\" ] && mv -f \"$BAK\" \"$EXE_PATH\" || true\n\
    err_notice \"AppImage auto-update to v$TARGET_VER failed and rolled back.\"\n\
    log \"ERROR: AppImage swap failed.\"\n\
  fi\n\
elif [ \"$MODE\" = 'linux_portable' ]; then\n\
  EXE_BAK=\"\"\n\
  if [ -n \"$EXE_PATH\" ]; then\n\
    EXE_BAK=\"${EXE_PATH}.pf-bak\"\n\
    [ -f \"$EXE_PATH\" ] && cp -f \"$EXE_PATH\" \"$EXE_BAK\" || true\n\
  fi\n\
  SC_BAK=\"${SIDECAR_PATH}.pf-bak\"\n\
  [ -f \"$SIDECAR_PATH\" ] && cp -f \"$SIDECAR_PATH\" \"$SC_BAK\" || true\n\
  CLI_BAK=\"\"\n\
  if [ -n \"$CLI_PATH\" ] && [ -f \"$CLI_PATH\" ]; then\n\
    CLI_BAK=\"${CLI_PATH}.pf-bak\"\n\
    cp -f \"$CLI_PATH\" \"$CLI_BAK\" || true\n\
  fi\n\
  OK=1\n\
  if [ -n \"$STAGED_EXE\" ] && [ -n \"$EXE_PATH\" ]; then\n\
    cp -f \"$STAGED_EXE\" \"$EXE_PATH\" && chmod 0755 \"$EXE_PATH\" || OK=0\n\
  fi\n\
  if [ \"$OK\" = '1' ]; then\n\
    cp -f \"$STAGED_SIDECAR\" \"$SIDECAR_PATH\" && chmod 0755 \"$SIDECAR_PATH\" || OK=0\n\
  fi\n\
  if [ \"$OK\" = '1' ] && [ -n \"$STAGED_CLI\" ] && [ -n \"$CLI_PATH\" ]; then\n\
    cp -f \"$STAGED_CLI\" \"$CLI_PATH\" && chmod 0755 \"$CLI_PATH\" || OK=0\n\
  fi\n\
  if [ \"$OK\" = '1' ]; then\n\
    [ -n \"$EXE_BAK\" ] && rm -f \"$EXE_BAK\" || true\n\
    rm -f \"$SC_BAK\" \"$ERR_PATH\"\n\
    [ -n \"$CLI_BAK\" ] && rm -f \"$CLI_BAK\" || true\n\
    log \"Linux portable update to v$TARGET_VER completed.\"\n\
  else\n\
    [ -n \"$EXE_BAK\" ] && [ -f \"$EXE_BAK\" ] && mv -f \"$EXE_BAK\" \"$EXE_PATH\" || true\n\
    [ -f \"$SC_BAK\" ] && mv -f \"$SC_BAK\" \"$SIDECAR_PATH\" || true\n\
    [ -n \"$CLI_BAK\" ] && [ -f \"$CLI_BAK\" ] && mv -f \"$CLI_BAK\" \"$CLI_PATH\" || true\n\
    err_notice \"Linux portable auto-update to v$TARGET_VER failed and rolled back.\"\n\
    log \"ERROR: Linux portable swap failed.\"\n\
  fi\n\
fi\n\
if [ \"$RELAUNCH\" = '1' ] && [ -x \"$EXE_PATH\" ]; then\n\
  nohup \"$EXE_PATH\" >/dev/null 2>&1 &\n\
fi\n",
    );
    s
}

#[cfg(windows)]
fn spawn_detached_updater(script_path: &Path) -> Result<(), String> {
    Command::new("powershell")
        .args([
            "-NoProfile",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| format!("Failed launching restart-and-patch helper: {}", e))?;
    Ok(())
}

#[cfg(not(windows))]
fn spawn_detached_updater(script_path: &Path) -> Result<(), String> {
    Command::new("nohup")
        .arg("/bin/sh")
        .arg(script_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed launching Linux restart-and-patch helper: {}", e))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Public entry points for GUI and CLI
// ---------------------------------------------------------------------------

pub fn check_latest_release_core() -> Result<ReleaseCheckSummary, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let staging_dir = updates_root_dir().join(format!("check-{}-{}", std::process::id(), stamp));
    std::fs::create_dir_all(&staging_dir).map_err(|e| e.to_string())?;
    let release_json_path = staging_dir.join("release.json");

    let fetch_res = (|| -> Result<ReleaseCheckSummary, String> {
        download_with_progress(
            GITHUB_RELEASES_API,
            &release_json_path,
            Some("application/vnd.github+json"),
            MAX_METADATA_BYTES,
            30,
            |_, _| {},
        )?;
        let text = std::fs::read_to_string(&release_json_path)
            .map_err(|e| format!("Failed reading release metadata: {}", e))?;
        let release: GitHubReleaseDto = serde_json::from_str(&text)
            .map_err(|e| format!("Invalid GitHub release metadata: {}", e))?;

        let latest_version = release
            .tag_name
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_string();
        let current_version = env!("CARGO_PKG_VERSION").to_string();
        let update_available = compare_semver(&latest_version, &current_version)? == Ordering::Greater;
        let install_kind = detect_install_kind();
        let auto_asset = select_asset_for_install(&release.assets, install_kind)
            .ok()
            .map(|a| a.name.clone());
        let has_sums = release
            .assets
            .iter()
            .any(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"));
        let release_url = release
            .html_url
            .filter(|u| u.starts_with("https://github.com/Archer-0-1/Patch-Forge/"))
            .unwrap_or_else(|| {
                "https://github.com/Archer-0-1/Patch-Forge/releases/latest".to_string()
            });

        Ok(ReleaseCheckSummary {
            current_version,
            latest_version,
            update_available,
            release_url,
            install_kind,
            auto_update_supported: auto_asset.is_some()
                && has_sums
                && install_kind != InstallKind::LinuxPackage,
            auto_update_asset: auto_asset,
            published_at: release.published_at,
        })
    })();

    let _ = std::fs::remove_dir_all(&staging_dir);
    fetch_res
}

pub fn run_self_update<F, E>(
    relaunch: bool,
    mut on_progress: F,
    on_exit_ready: E,
) -> Result<UpdateLaunchResult, String>
where
    F: FnMut(UpdateProgressEvent),
    E: FnOnce(),
{
    let _guard = UpdateSessionGuard::try_acquire()?;

    let current_exe = strip_verbatim_prefix(
        &std::env::current_exe()
            .map_err(|e| format!("Could not locate current executable: {}", e))?,
    );
    let install_dir = current_exe
        .parent()
        .ok_or_else(|| "Could not determine PatchForge install directory.".to_string())?
        .to_path_buf();

    #[cfg(debug_assertions)]
    {
        let norm = install_dir.to_string_lossy().to_ascii_lowercase();
        if norm.ends_with(r"\target\debug") || norm.ends_with("/target/debug") {
            return Err(
                "In-app auto-update is disabled for local debug builds. Download the latest release manually instead."
                    .to_string(),
            );
        }
    }

    let appimage_env = std::env::var("APPIMAGE").ok();
    let install_kind = detect_install_kind_for_dir_and_env(&install_dir, appimage_env.as_deref());

    let effective_exe_path = if install_kind == InstallKind::AppImage {
        let p = PathBuf::from(appimage_env.clone().unwrap_or_default());
        let parent = p
            .parent()
            .ok_or_else(|| "Could not determine AppImage directory.".to_string())?;
        test_dir_writable(parent)?;
        p
    } else {
        if matches!(install_kind, InstallKind::Portable | InstallKind::LinuxPortable) {
            test_dir_writable(&install_dir)?;
        }
        current_exe.clone()
    };

    if install_kind == InstallKind::LinuxPackage {
        return Err(
            "System package installs (.deb / .rpm) cannot overwrite themselves in-place. Download the new package from GitHub Releases."
                .to_string(),
        );
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let staging_dir = updates_root_dir().join(format!("staging-{}-{}", std::process::id(), stamp));
    let _ = std::fs::remove_dir_all(&staging_dir);
    std::fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Failed creating update staging directory: {}", e))?;

    let result = (|| -> Result<(UpdateLaunchResult, PathBuf), String> {
        emit_progress(
            &mut on_progress,
            "checking",
            "Fetching latest release metadata from GitHub...".to_string(),
            0,
            None,
        );
        let release_json_path = staging_dir.join("release.json");
        download_with_progress(
            GITHUB_RELEASES_API,
            &release_json_path,
            Some("application/vnd.github+json"),
            MAX_METADATA_BYTES,
            30,
            |_, _| {},
        )?;
        let release_text = std::fs::read_to_string(&release_json_path)
            .map_err(|e| format!("Failed reading release metadata: {}", e))?;
        let release: GitHubReleaseDto = serde_json::from_str(&release_text)
            .map_err(|e| format!("Invalid GitHub release metadata: {}", e))?;

        let latest_version = release
            .tag_name
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_string();
        let current_version = env!("CARGO_PKG_VERSION");
        if compare_semver(&latest_version, current_version)? != Ordering::Greater {
            return Err(format!(
                "No newer release available (current v{}, latest v{}).",
                current_version, latest_version
            ));
        }

        let asset = select_asset_for_install(&release.assets, install_kind)?;
        validate_asset_filename(&asset.name)?;
        validate_download_url(&asset.browser_download_url, false)?;

        let sums_asset = release
            .assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
            .ok_or_else(|| {
                "Latest GitHub release is missing SHA256SUMS.txt; aborting auto-update for safety."
                    .to_string()
            })?;
        validate_asset_filename(&sums_asset.name)?;
        validate_download_url(&sums_asset.browser_download_url, false)?;

        emit_progress(
            &mut on_progress,
            "checking",
            format!("Fetching SHA256SUMS.txt for v{}...", latest_version),
            0,
            None,
        );
        let sums_path = staging_dir.join("SHA256SUMS.txt");
        download_with_progress(
            &sums_asset.browser_download_url,
            &sums_path,
            None,
            MAX_METADATA_BYTES,
            30,
            |_, _| {},
        )?;
        let sums_text = std::fs::read_to_string(&sums_path)
            .map_err(|e| format!("Failed reading SHA256SUMS.txt: {}", e))?;
        let expected_sha256 =
            resolve_expected_sha256(&sums_text, &asset.name, asset.digest.as_deref())?;

        let payload_path = staging_dir.join(&asset.name);
        let total_hint = if asset.size > 0 {
            Some(asset.size)
        } else {
            None
        };
        emit_progress(
            &mut on_progress,
            "downloading",
            format!("Downloading {}...", asset.name),
            0,
            total_hint,
        );
        download_with_progress(
            &asset.browser_download_url,
            &payload_path,
            None,
            MAX_PACKAGE_BYTES,
            300,
            |done, total| {
                emit_progress(
                    &mut on_progress,
                    "downloading",
                    format!("Downloading {}...", asset.name),
                    done,
                    total.or(total_hint),
                );
            },
        )?;

        let actual_size = std::fs::metadata(&payload_path)
            .map_err(|e| format!("Failed checking downloaded file size: {}", e))?
            .len();
        if actual_size < MIN_PACKAGE_BYTES {
            let _ = std::fs::remove_file(&payload_path);
            return Err("Downloaded update package is unexpectedly small.".to_string());
        }
        if asset.size > 0 && actual_size != asset.size {
            let _ = std::fs::remove_file(&payload_path);
            return Err(format!(
                "Downloaded size mismatch (got {} bytes, expected {} bytes).",
                actual_size, asset.size
            ));
        }

        emit_progress(
            &mut on_progress,
            "verifying",
            "Verifying SHA-256 checksum against SHA256SUMS.txt...".to_string(),
            actual_size,
            Some(actual_size),
        );
        let actual_sha256 = sha256_file_hex(&payload_path)?;
        if actual_sha256 != expected_sha256 {
            let _ = std::fs::remove_file(&payload_path);
            return Err(
                "SHA-256 checksum verification failed! The downloaded file was deleted and nothing was modified."
                    .to_string(),
            );
        }

        let (staged_exe_path, staged_sidecar_path, staged_cli_path) = match install_kind {
            #[cfg(windows)]
            InstallKind::Portable => {
                emit_progress(
                    &mut on_progress,
                    "preparing",
                    "Extracting verified portable package...".to_string(),
                    actual_size,
                    Some(actual_size),
                );
                let extract_dir = staging_dir.join("extracted");
                let (exe, sidecar, cli) = extract_portable_zip(&payload_path, &extract_dir)?;
                (
                    Some(exe.to_string_lossy().to_string()),
                    Some(sidecar.to_string_lossy().to_string()),
                    cli.map(|p| p.to_string_lossy().to_string()),
                )
            }
            #[cfg(not(windows))]
            InstallKind::LinuxPortable => {
                emit_progress(
                    &mut on_progress,
                    "preparing",
                    "Extracting verified Linux portable archive...".to_string(),
                    actual_size,
                    Some(actual_size),
                );
                let extract_dir = staging_dir.join("extracted");
                let (exe, sidecar, cli) =
                    extract_linux_portable_tarball(&payload_path, &extract_dir)?;
                (
                    Some(exe.to_string_lossy().to_string()),
                    Some(sidecar.to_string_lossy().to_string()),
                    cli.map(|p| p.to_string_lossy().to_string()),
                )
            }
            _ => (None, None, None),
        };

        let (job_exe_path, staged_exe_path) =
            if matches!(install_kind, InstallKind::Portable | InstallKind::LinuxPortable) {
                let portable_gui_exe = resolve_portable_gui_exe_path(&install_dir, &current_exe);
                let job_exe = portable_gui_exe
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                let staged_exe = if portable_gui_exe.is_some() {
                    staged_exe_path
                } else {
                    None
                };
                (job_exe, staged_exe)
            } else {
                (
                    effective_exe_path.to_string_lossy().to_string(),
                    staged_exe_path,
                )
            };

        let sidecar_name = if cfg!(windows) {
            "SteamSidecar.exe"
        } else {
            "SteamSidecar"
        };
        let cli_name = if cfg!(windows) {
            "patchforge-cli.exe"
        } else {
            "patchforge-cli"
        };
        let job = UpdateJobConfig {
            mode: install_kind.as_str().to_string(),
            pid: std::process::id(),
            install_dir: install_dir.to_string_lossy().to_string(),
            exe_path: job_exe_path,
            sidecar_path: install_dir
                .join(sidecar_name)
                .to_string_lossy()
                .to_string(),
            cli_path: Some(install_dir.join(cli_name).to_string_lossy().to_string()),
            payload_path: payload_path.to_string_lossy().to_string(),
            staged_exe_path,
            staged_sidecar_path,
            staged_cli_path,
            staging_dir: staging_dir.to_string_lossy().to_string(),
            log_path: update_log_path().to_string_lossy().to_string(),
            error_notice_path: last_error_notice_path().to_string_lossy().to_string(),
            target_version: latest_version.clone(),
            relaunch,
        };

        let job_path = staging_dir.join("update-job.json");
        let job_json = serde_json::to_string_pretty(&job).map_err(|e| e.to_string())?;
        let mut jf = std::fs::File::create(&job_path).map_err(|e| e.to_string())?;
        jf.write_all(job_json.as_bytes()).map_err(|e| e.to_string())?;

        #[cfg(windows)]
        let script_path = {
            let p = staging_dir.join("apply-update.ps1");
            std::fs::write(&p, APPLY_UPDATE_PS_SCRIPT.as_bytes())
                .map_err(|e| format!("Failed writing update helper script: {}", e))?;
            p
        };

        #[cfg(not(windows))]
        let script_path = {
            use std::os::unix::fs::PermissionsExt;
            let p = staging_dir.join("apply-update.sh");
            std::fs::write(&p, build_linux_apply_script(&job).as_bytes())
                .map_err(|e| format!("Failed writing Linux update helper script: {}", e))?;
            let mut perms = std::fs::metadata(&p).map_err(|e| e.to_string())?.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&p, perms);
            p
        };

        emit_progress(
            &mut on_progress,
            "restarting",
            format!(
                "Verified v{} — restarting PatchForge to apply update...",
                latest_version
            ),
            actual_size,
            Some(actual_size),
        );

        Ok((
            UpdateLaunchResult {
                version: latest_version,
                install_kind,
                asset_name: asset.name.clone(),
                sha256: actual_sha256,
            },
            script_path,
        ))
    })();

    let (launch_result, script_path) = match result {
        Ok(pair) => pair,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(err);
        }
    };

    if CANCEL_UPDATE.load(AtomicOrdering::SeqCst) {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err("Update cancelled.".to_string());
    }

    if is_patching() {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err("Cannot restart while a game patch is in progress.".to_string());
    }

    spawn_detached_updater(&script_path).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&staging_dir);
    })?;

    on_exit_ready();

    Ok(launch_result)
}

#[cfg(test)]
mod tests {
    use super::{
        cleanup_stale_staging_dirs_in, compare_semver, detect_install_kind_for_dir_and_env,
        parse_sha256sums, resolve_expected_sha256, select_asset_for_install, sha256_bytes_hex,
        sha256_file_hex, strip_verbatim_prefix, validate_asset_filename, validate_download_url,
        validate_tar_entry_name, GitHubAssetDto, InstallKind,
    };
    use std::cmp::Ordering;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_bytes_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_bytes_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            sha256_bytes_hex(&million_a),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );

        let dir = tempdir().unwrap();
        let file = dir.path().join("sample.bin");
        std::fs::write(&file, &million_a).unwrap();
        assert_eq!(
            sha256_file_hex(&file).unwrap(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn semver_comparison_handles_v_prefix_and_prereleases() {
        assert_eq!(compare_semver("v1.0.4", "1.0.3").unwrap(), Ordering::Greater);
        assert_eq!(compare_semver("1.0.10", "1.0.9").unwrap(), Ordering::Greater);
        assert_eq!(compare_semver("1.0.3", "v1.0.3").unwrap(), Ordering::Equal);
        assert_eq!(compare_semver("1.0.3", "1.0.4").unwrap(), Ordering::Less);
        assert_eq!(
            compare_semver("1.0.4", "1.0.4-beta.1").unwrap(),
            Ordering::Greater
        );
        assert_eq!(
            compare_semver("1.0.4-beta.10", "1.0.4-beta.2").unwrap(),
            Ordering::Greater
        );
        assert!(compare_semver("not-a-version", "1.0.3").is_err());
    }

    #[test]
    fn checksum_parser_and_dual_verification_fail_closed() {
        let h_setup = "d5e51bea6d15293748d90f04d3f49f77af9ab6185b6f6453b666b245fed40367";
        let h_zip = "cef47cf0b8231679282aac0c344acb4c44253f1382256077da4661101c34539f";
        let sums = format!(
            "\u{feff}{}  PatchForge_1.0.3_x64-setup.exe\r\n{} *PatchForge-v1.0.3-windows-x64-portable.zip\r\n",
            h_setup, h_zip
        );

        assert_eq!(
            parse_sha256sums(&sums, "PatchForge_1.0.3_x64-setup.exe").as_deref(),
            Some(h_setup)
        );
        assert_eq!(
            parse_sha256sums(&sums, "patchforge-v1.0.3-windows-x64-portable.zip").as_deref(),
            Some(h_zip)
        );
        assert_eq!(parse_sha256sums(&sums, "PatchForge_1.0.3_x64-setup.exe.sig"), None);

        assert_eq!(
            resolve_expected_sha256(
                &sums,
                "PatchForge_1.0.3_x64-setup.exe",
                Some(&format!("sha256:{}", h_setup.to_ascii_uppercase()))
            )
            .unwrap(),
            h_setup
        );
        assert!(resolve_expected_sha256(
            &sums,
            "PatchForge_1.0.3_x64-setup.exe",
            Some(&format!("sha256:{}", h_zip))
        )
        .is_err());
        assert!(resolve_expected_sha256(&sums, "Missing.exe", None).is_err());
    }

    #[test]
    fn download_url_and_filename_validation_block_untrusted_targets() {
        assert!(validate_download_url(
            "https://api.github.com/repos/Archer-0-1/Patch-Forge/releases/latest",
            false
        )
        .is_ok());
        assert!(validate_download_url(
            "https://github.com/Archer-0-1/Patch-Forge/releases/download/v1.0.3/PatchForge_1.0.3_x64-setup.exe",
            false
        )
        .is_ok());
        assert!(validate_download_url(
            "https://release-assets.githubusercontent.com/github-production-release-asset/123?sig=abc",
            false
        )
        .is_err());
        assert!(validate_download_url(
            "https://release-assets.githubusercontent.com/github-production-release-asset/123?sig=abc",
            true
        )
        .is_ok());
        assert!(validate_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/123",
            true
        )
        .is_ok());
        assert!(validate_download_url(
            "https://github.com@evil.example/Archer-0-1/Patch-Forge/releases/latest",
            true
        )
        .is_err());
        assert!(validate_download_url(
            "https://github.com:444/Archer-0-1/Patch-Forge/releases/latest",
            true
        )
        .is_err());
        assert!(validate_download_url(
            "http://github.com/Archer-0-1/Patch-Forge/releases/latest",
            true
        )
        .is_err());
        assert!(validate_asset_filename("PatchForge_1.0.4_x64-setup.exe").is_ok());
        assert!(validate_asset_filename("../evil.exe").is_err());
        assert!(validate_asset_filename("sub/setup.exe").is_err());
    }

    #[test]
    fn install_kind_and_asset_selection_match_layout() {
        let dir = tempdir().unwrap();
        #[cfg(windows)]
        {
            assert_eq!(
                detect_install_kind_for_dir_and_env(dir.path(), None),
                InstallKind::Portable
            );
            std::fs::write(dir.path().join("uninstall.exe"), b"uninst").unwrap();
            assert_eq!(
                detect_install_kind_for_dir_and_env(dir.path(), None),
                InstallKind::Nsis
            );
        }
        #[cfg(not(windows))]
        {
            assert_eq!(
                detect_install_kind_for_dir_and_env(dir.path(), Some("/tmp/PatchForge.AppImage")),
                InstallKind::AppImage
            );
            assert_eq!(
                detect_install_kind_for_dir_and_env(Path::new("/usr/bin"), None),
                InstallKind::LinuxPackage
            );
            std::fs::write(dir.path().join("SteamSidecar"), b"sc").unwrap();
            assert_eq!(
                detect_install_kind_for_dir_and_env(dir.path(), None),
                InstallKind::LinuxPortable
            );
        }

        let assets = vec![
            GitHubAssetDto {
                name: "PatchForge_1.0.4_x64-setup.exe".into(),
                browser_download_url: "https://github.com/Archer-0-1/Patch-Forge/releases/download/v1.0.4/PatchForge_1.0.4_x64-setup.exe".into(),
                size: 34_000_000,
                digest: None,
            },
            GitHubAssetDto {
                name: "PatchForge-v1.0.4-windows-x64-portable.zip".into(),
                browser_download_url: "https://github.com/Archer-0-1/Patch-Forge/releases/download/v1.0.4/PatchForge-v1.0.4-windows-x64-portable.zip".into(),
                size: 36_000_000,
                digest: None,
            },
            GitHubAssetDto {
                name: "PatchForge_1.0.4_amd64.AppImage".into(),
                browser_download_url: "https://github.com/Archer-0-1/Patch-Forge/releases/download/v1.0.4/PatchForge_1.0.4_amd64.AppImage".into(),
                size: 90_000_000,
                digest: None,
            },
            GitHubAssetDto {
                name: "PatchForge-v1.0.4-linux-x64-portable.tar.gz".into(),
                browser_download_url: "https://github.com/Archer-0-1/Patch-Forge/releases/download/v1.0.4/PatchForge-v1.0.4-linux-x64-portable.tar.gz".into(),
                size: 40_000_000,
                digest: None,
            },
        ];

        assert_eq!(
            select_asset_for_install(&assets, InstallKind::Nsis)
                .unwrap()
                .name,
            "PatchForge_1.0.4_x64-setup.exe"
        );
        assert_eq!(
            select_asset_for_install(&assets, InstallKind::Portable)
                .unwrap()
                .name,
            "PatchForge-v1.0.4-windows-x64-portable.zip"
        );
        assert_eq!(
            select_asset_for_install(&assets, InstallKind::AppImage)
                .unwrap()
                .name,
            "PatchForge_1.0.4_amd64.AppImage"
        );
        assert_eq!(
            select_asset_for_install(&assets, InstallKind::LinuxPortable)
                .unwrap()
                .name,
            "PatchForge-v1.0.4-linux-x64-portable.tar.gz"
        );
        assert!(select_asset_for_install(&assets, InstallKind::LinuxPackage).is_err());
    }

    #[test]
    fn tar_entry_validation_blocks_slip_links_and_absolute_paths() {
        assert!(validate_tar_entry_name("patchforge", Some('-')).is_ok());
        assert!(validate_tar_entry_name("./SteamSidecar", Some('-')).is_ok());
        assert!(validate_tar_entry_name("../evil", Some('-')).is_err());
        assert!(validate_tar_entry_name("/etc/passwd", Some('-')).is_err());
        assert!(validate_tar_entry_name("link", Some('l')).is_err());
        assert!(validate_tar_entry_name("hard", Some('h')).is_err());
        assert!(validate_tar_entry_name(r"C:\bad.exe", Some('-')).is_err());
    }

    #[test]
    fn strip_verbatim_prefix_and_staging_cleanup_preserve_active_dirs() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\demo\AppData\Local\PatchForge")),
            Path::new(r"C:\Users\demo\AppData\Local\PatchForge")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Games\PatchForge")),
            Path::new(r"C:\Games\PatchForge")
        );

        let dir = tempdir().unwrap();
        let old_stage = dir.path().join("staging-100-1700000000");
        let cur_stage = dir.path().join("staging-4242-1700000001");
        let unrelated = dir.path().join("keep-dir");
        std::fs::create_dir_all(&old_stage).unwrap();
        std::fs::create_dir_all(&cur_stage).unwrap();
        std::fs::create_dir_all(&unrelated).unwrap();
        std::fs::write(old_stage.join("old.bin"), b"1").unwrap();
        std::fs::write(cur_stage.join("cur.bin"), b"2").unwrap();
        std::fs::write(dir.path().join("last-update-error.txt"), b"keep").unwrap();

        cleanup_stale_staging_dirs_in(dir.path(), 4242);

        assert!(!old_stage.exists());
        assert!(cur_stage.join("cur.bin").exists());
        assert!(unrelated.exists());
        assert!(dir.path().join("last-update-error.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn encoded_command_base64_and_portable_zip_extraction_work_and_block_zip_slip() {
        use super::{encode_ps_utf16le_base64, extract_portable_zip, CREATE_NO_WINDOW};
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        assert_eq!(encode_ps_utf16le_base64(""), "");
        assert_eq!(encode_ps_utf16le_base64("a"), "YQA=");
        assert_eq!(encode_ps_utf16le_base64("ab"), "YQBiAA==");
        assert_eq!(encode_ps_utf16le_base64("abc"), "YQBiAGMA");

        let dir = tempdir().unwrap();
        let good_zip = dir.path().join("good.zip");
        let bad_zip = dir.path().join("slip.zip");
        let make_zips_ps = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$fs1 = [System.IO.File]::Open($env:T_GOOD, [System.IO.FileMode]::Create)
$z1 = New-Object System.IO.Compression.ZipArchive($fs1, [System.IO.Compression.ZipArchiveMode]::Create)
$payload = New-Object byte[] (128 * 1024)
$payload[0] = 0x4D; $payload[1] = 0x5A
foreach ($n in @('PatchForge.exe', 'SteamSidecar.exe')) {
    $e = $z1.CreateEntry($n); $s = $e.Open(); $s.Write($payload, 0, $payload.Length); $s.Dispose()
}
$z1.Dispose(); $fs1.Dispose()

$fs2 = [System.IO.File]::Open($env:T_BAD, [System.IO.FileMode]::Create)
$z2 = New-Object System.IO.Compression.ZipArchive($fs2, [System.IO.Compression.ZipArchiveMode]::Create)
$e2 = $z2.CreateEntry('../escaped.txt'); $s2 = $e2.Open()
$b2 = [Text.Encoding]::ASCII.GetBytes('bad'); $s2.Write($b2, 0, $b2.Length); $s2.Dispose()
$z2.Dispose(); $fs2.Dispose()
"#;
        let status = Command::new("powershell")
            .args(["-NoProfile", "-EncodedCommand", &encode_ps_utf16le_base64(make_zips_ps)])
            .env("T_GOOD", &good_zip)
            .env("T_BAD", &bad_zip)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .unwrap();
        assert!(status.success());

        let good_out = dir.path().join("good_out");
        let (exe, sidecar, cli) = extract_portable_zip(&good_zip, &good_out).unwrap();
        assert!(exe.is_file());
        assert!(sidecar.is_file());
        assert!(cli.is_none());
        assert_eq!(std::fs::metadata(&exe).unwrap().len(), 128 * 1024);

        let bad_out = dir.path().join("bad_out");
        let err = extract_portable_zip(&bad_zip, &bad_out).unwrap_err();
        assert!(
            err.to_ascii_lowercase().contains("traversal"),
            "unexpected error: {}",
            err
        );
        assert!(!dir.path().join("escaped.txt").exists());
    }

    #[test]
    fn portable_gui_exe_resolution_distinguishes_gui_and_standalone_cli() {
        use super::resolve_portable_gui_exe_path;

        let combo_dir = tempdir().unwrap();
        let gui_name = if cfg!(windows) {
            "PatchForge.exe"
        } else {
            "patchforge"
        };
        let cli_name = if cfg!(windows) {
            "patchforge-cli.exe"
        } else {
            "patchforge-cli"
        };
        let gui_path = combo_dir.path().join(gui_name);
        let cli_path = combo_dir.path().join(cli_name);
        std::fs::write(&gui_path, b"gui").unwrap();
        std::fs::write(&cli_path, b"cli").unwrap();

        assert_eq!(
            resolve_portable_gui_exe_path(combo_dir.path(), &gui_path),
            Some(gui_path.clone())
        );
        assert_eq!(
            resolve_portable_gui_exe_path(combo_dir.path(), &cli_path),
            Some(gui_path)
        );

        let cli_only_dir = tempdir().unwrap();
        let standalone_cli = cli_only_dir.path().join(cli_name);
        let sidecar_name = if cfg!(windows) {
            "SteamSidecar.exe"
        } else {
            "SteamSidecar"
        };
        std::fs::write(&standalone_cli, b"cli").unwrap();
        std::fs::write(cli_only_dir.path().join(sidecar_name), b"sidecar").unwrap();

        assert_eq!(
            resolve_portable_gui_exe_path(cli_only_dir.path(), &standalone_cli),
            None
        );
    }
}
