use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static LOG_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub ram_budget_mb: u64,
    pub full_verify: bool,
    pub fast_mode: bool,
    pub custom_libraries: Vec<String>,
    pub custom_cache_dir: Option<String>,
    pub cdn_threads: Option<u32>,
    pub io_window_mb: Option<u64>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            ram_budget_mb: 2048,
            full_verify: false,
            fast_mode: false,
            custom_libraries: Vec::new(),
            custom_cache_dir: None,
            cdn_threads: None,
            io_window_mb: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSteamSession {
    pub account_name: String,
    pub storage: String,
}

pub fn format_utc_now() -> (String, String) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    // Howard Hinnant's civil-from-days algorithm (UTC)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    if m <= 2 {
        y += 1;
    }

    (
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}Z", y, m, d, hour, min, sec),
        format!("{:04}{:02}{:02}-{:02}{:02}{:02}", y, m, d, hour, min, sec),
    )
}

pub fn app_data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("PATCHFORGE_DATA_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if std::fs::create_dir_all(&p).is_ok() {
                return p;
            }
        }
    }
    let dir = dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("PatchForge");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn session_file_path() -> PathBuf {
    app_data_dir().join("session.json")
}

pub fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

pub fn runtime_log_path() -> PathBuf {
    app_data_dir().join("patchforge.log")
}

pub fn load_settings() -> AppSettings {
    let p = settings_path();
    let Ok(text) = std::fs::read_to_string(p) else {
        return AppSettings::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn sanitize_settings(mut settings: AppSettings) -> AppSettings {
    settings.ram_budget_mb = settings.ram_budget_mb.clamp(512, 32768);
    settings.custom_libraries = settings
        .custom_libraries
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if let Some(ref custom) = settings.custom_cache_dir {
        let trimmed = custom.trim().to_string();
        settings.custom_cache_dir = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
    }
    settings.cdn_threads = settings.cdn_threads.map(|t| t.clamp(4, 64));
    settings.io_window_mb = settings.io_window_mb.map(|mb| mb.clamp(8, 256));
    settings
}

pub fn save_settings(settings: AppSettings) -> Result<AppSettings, String> {
    let cleaned = sanitize_settings(settings);
    let json = serde_json::to_string_pretty(&cleaned).map_err(|e| e.to_string())?;
    std::fs::write(settings_path(), json).map_err(|e| e.to_string())?;
    Ok(cleaned)
}

fn scope_cache_dir(raw: &str) -> PathBuf {
    let mut p = PathBuf::from(raw);
    let already_scoped = p
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("PatchForgeCache"))
        .unwrap_or(false);
    if !already_scoped {
        p = p.join("PatchForgeCache");
    }
    p
}

pub fn cache_root(settings: &AppSettings) -> PathBuf {
    if let Ok(env_cache) = std::env::var("PATCHFORGE_CACHE_DIR") {
        let trimmed = env_cache.trim();
        if !trimmed.is_empty() {
            let p = scope_cache_dir(trimmed);
            if std::fs::create_dir_all(&p).is_ok() {
                return p;
            }
        }
    }
    if let Some(ref custom) = settings.custom_cache_dir {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let p = scope_cache_dir(trimmed);
            if std::fs::create_dir_all(&p).is_ok() {
                return p;
            }
        }
    }
    let base = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("PatchForge");
    let _ = std::fs::create_dir_all(&base);
    base
}

pub fn work_dir_for(app_id: u32, settings: &AppSettings) -> PathBuf {
    let base = cache_root(settings).join(format!("app_{}", app_id));
    let _ = std::fs::create_dir_all(&base);
    base
}

pub fn dir_size_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size_bytes(&p));
        } else if let Ok(m) = entry.metadata() {
            total = total.saturating_add(m.len());
        }
    }
    total
}

pub fn clear_patch_cache_in_dir(cache: &Path) -> Result<u64, String> {
    let mut freed = 0u64;
    if cache.exists() {
        for entry in std::fs::read_dir(cache).map_err(|e| e.to_string())?.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            // Only remove PatchForge's own per-app cache folders (`app_<appid>`), never unrelated user files
            if p.is_dir() && name.starts_with("app_") {
                let sz = dir_size_bytes(&p);
                if std::fs::remove_dir_all(&p).is_ok() {
                    freed = freed.saturating_add(sz);
                }
            }
        }
    }
    Ok(freed)
}

pub fn get_saved_steam_session() -> Option<SavedSteamSession> {
    let text = std::fs::read_to_string(session_file_path()).ok()?;
    let val: serde_json::Value = serde_json::from_str(&text).ok()?;
    let account_name = val
        .get("AccountName")
        .or_else(|| val.get("accountName"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())?;
    let default_storage = if cfg!(windows) { "dpapi" } else { "file_0600" };
    let storage = val
        .get("Storage")
        .or_else(|| val.get("storage"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_storage)
        .to_string();
    Some(SavedSteamSession {
        account_name,
        storage,
    })
}

pub fn get_saved_steam_account() -> Option<String> {
    get_saved_steam_session().map(|s| s.account_name)
}

pub fn default_token_storage_label() -> &'static str {
    if cfg!(windows) {
        "dpapi"
    } else {
        if let Ok(pref) = std::env::var("PATCHFORGE_TOKEN_STORAGE") {
            let p = pref.trim().to_ascii_lowercase();
            if p == "file" || p == "file_0600" {
                return "file_0600";
            }
            if p == "secret_service" {
                return "secret_service";
            }
        }
        if std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
            && which_in_path("secret-tool").is_some()
        {
            "secret_service"
        } else {
            "file_0600"
        }
    }
}

pub fn which_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn replace_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let lower_h = haystack.to_ascii_lowercase();
    let lower_n = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0usize;
    while let Some(pos) = lower_h[i..].find(&lower_n) {
        let abs = i + pos;
        out.push_str(&haystack[i..abs]);
        out.push_str(replacement);
        i = abs + needle.len();
    }
    out.push_str(&haystack[i..]);
    out
}

pub fn sanitize_diagnostic_text(text: &str, steam_account: Option<&str>) -> String {
    let mut out = text.to_string();

    for var in ["USERNAME", "USER", "LOGNAME"] {
        if let Ok(user) = std::env::var(var) {
            let trimmed = user.trim();
            if trimmed.len() >= 2 {
                out = replace_case_insensitive(
                    &out,
                    &format!(r"\Users\{}\", trimmed),
                    r"\Users\<USER>\",
                );
                out = replace_case_insensitive(
                    &out,
                    &format!("/Users/{}/", trimmed),
                    "/Users/<USER>/",
                );
                out = replace_case_insensitive(
                    &out,
                    &format!("/home/{}/", trimmed),
                    "/home/<USER>/",
                );
            }
        }
    }

    if let Some(home) = dirs::home_dir() {
        let home_str = home.to_string_lossy();
        let trimmed = home_str.trim_end_matches(['/', '\\']);
        if trimmed.len() >= 3 && !matches!(trimmed, "/root" | "/") {
            out = replace_case_insensitive(&out, trimmed, "<HOME>");
        }
    }

    if let Some(acc) = steam_account {
        let trimmed = acc.trim();
        if trimmed.len() >= 2 {
            out = replace_case_insensitive(&out, trimmed, "<STEAM_USER>");
        }
    }

    // Redact SteamID64 LastOwner lines from appmanifest_*.acf
    let mut cleaned_lines = Vec::new();
    for line in out.lines() {
        if line.contains("\"LastOwner\"") {
            let indent = &line[..line.len() - line.trim_start().len()];
            cleaned_lines.push(format!("{}\"LastOwner\"\t\t\"<REDACTED>\"", indent));
        } else {
            cleaned_lines.push(line.to_string());
        }
    }
    if out.ends_with('\n') {
        cleaned_lines.join("\n") + "\n"
    } else {
        cleaned_lines.join("\n")
    }
}

pub fn append_runtime_log(level: &str, msg: &str) {
    use std::io::Write as IoWrite;
    let Ok(_guard) = LOG_LOCK.lock() else {
        return;
    };
    let path = runtime_log_path();
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 512 * 1024 {
            let bak = path.with_extension("log.1");
            let _ = std::fs::remove_file(&bak);
            let _ = std::fs::rename(&path, &bak);
        }
    }
    let (ts, _) = format_utc_now();
    let acc = get_saved_steam_account();
    let clean = sanitize_diagnostic_text(msg, acc.as_deref()).replace(['\r', '\n'], " ");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "[{}] [{}] {}", ts, level, clean);
    }
}

/// Safely joins a manifest-relative path under `root`, rejecting traversal, drive prefixes
/// (on ALL OSes), NUL bytes, and rooted paths so an untrusted manifest cannot touch outside
/// `install_root`.
pub fn safe_join_relative(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() || rel.contains('\0') {
        return Err("Empty or invalid relative path in manifest.".to_string());
    }
    let normalized = rel.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!("Manifest path cannot be rooted: {}", rel));
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("Manifest path cannot contain a drive prefix: {}", rel));
    }
    let mut joined = root.to_path_buf();
    let mut has_component = false;
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(seg) => {
                has_component = true;
                joined.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Unsafe path component in manifest: {}", rel));
            }
        }
    }
    if !has_component {
        return Err(format!("Manifest path resolves to install root: {}", rel));
    }
    Ok(joined)
}

pub fn validate_release_url(url: &str) -> Result<(), String> {
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Invalid URL format.".to_string());
    }
    let allowed = url.starts_with("https://github.com/Archer-0-1/Patch-Forge/")
        || url.starts_with("https://release-assets.githubusercontent.com/")
        || url.starts_with("https://objects.githubusercontent.com/");
    if !allowed {
        return Err("Blocked external URL outside PatchForge GitHub releases.".to_string());
    }
    Ok(())
}

pub fn open_folder_in_os(path: &Path) -> Result<(), String> {
    if !path.is_dir() {
        return Err(format!("Path is not an existing directory: {}", path.display()));
    }
    #[cfg(windows)]
    {
        Command::new("explorer")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn open_external_url_in_os(url: &str) -> Result<(), String> {
    validate_release_url(url)?;
    #[cfg(windows)]
    {
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        clear_patch_cache_in_dir, safe_join_relative, sanitize_diagnostic_text,
        validate_release_url,
    };
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn release_url_validation_allows_only_patchforge_github_https() {
        assert!(validate_release_url(
            "https://github.com/Archer-0-1/Patch-Forge/releases/tag/v1.0.1"
        )
        .is_ok());
        assert!(validate_release_url(
            "https://github.com/Archer-0-1/Patch-Forge/releases/download/v1.0.1/PatchForge_1.0.1_x64-setup.exe"
        )
        .is_ok());
        assert!(validate_release_url(
            "https://github.com/Archer-0-1/Patch-Forge/issues/new?template=bug_report.yml"
        )
        .is_ok());
        assert!(validate_release_url(
            "http://github.com/Archer-0-1/Patch-Forge/releases/latest"
        )
        .is_err());
        assert!(validate_release_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(validate_release_url(
            "https://github.com/Archer-0-1/Patch-Forge/releases/latest & calc.exe"
        )
        .is_err());
        assert!(validate_release_url("https://evil.example.com/setup.exe").is_err());
    }

    #[test]
    fn safe_join_relative_blocks_traversal_and_drive_prefixes_on_all_oses() {
        let root = Path::new("/Games/ARK");
        assert!(safe_join_relative(root, "ShooterGame/Content/Paks/pak0.ucas").is_ok());
        assert!(safe_join_relative(root, "../Steam/steam.exe").is_err());
        assert!(safe_join_relative(root, r"ShooterGame\..\..\Windows\win.ini").is_err());
        assert!(safe_join_relative(root, "/etc/passwd").is_err());
        assert!(safe_join_relative(root, r"C:\Windows\System32\cmd.exe").is_err());
        assert!(safe_join_relative(root, "D:/SteamLibrary/foo").is_err());
        assert!(safe_join_relative(root, "").is_err());
    }

    #[test]
    fn clear_patch_cache_only_removes_app_dirs() {
        let dir = tempdir().unwrap();
        let app_dir = dir.path().join("app_2399830");
        let user_dir = dir.path().join("UserImportantFiles");
        let user_file = dir.path().join("notes.txt");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(app_dir.join("c.chunk"), b"123456").unwrap();
        std::fs::write(user_dir.join("keep.txt"), b"keep").unwrap();
        std::fs::write(&user_file, b"keep").unwrap();

        let freed = clear_patch_cache_in_dir(dir.path()).unwrap();
        assert_eq!(freed, 6);
        assert!(!app_dir.exists());
        assert!(user_dir.join("keep.txt").exists());
        assert!(user_file.exists());
    }

    #[test]
    fn sanitize_diagnostic_text_redacts_user_and_last_owner() {
        let raw = "Logged in as SomeSteamAcc\n\t\"LastOwner\"\t\t\"76561199999999999\"\n";
        let sanitized = sanitize_diagnostic_text(raw, Some("SomeSteamAcc"));
        assert!(!sanitized.contains("SomeSteamAcc"));
        assert!(!sanitized.contains("76561199999999999"));
        assert!(sanitized.contains("<STEAM_USER>"));
        assert!(sanitized.contains("<REDACTED>"));
    }

    #[test]
    fn settings_backward_compatible_and_clamps_tuning_fields() {
        use super::{sanitize_settings, AppSettings};
        let legacy = r#"{"ram_budget_mb":4096,"full_verify":true,"fast_mode":false,"custom_libraries":["  D:\\Lib  ",""],"custom_cache_dir":"   "}"#;
        let parsed: AppSettings = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.ram_budget_mb, 4096);
        assert!(parsed.cdn_threads.is_none());
        assert!(parsed.io_window_mb.is_none());

        let clamped = sanitize_settings(AppSettings {
            ram_budget_mb: 128,
            cdn_threads: Some(256),
            io_window_mb: Some(1),
            ..parsed
        });
        assert_eq!(clamped.ram_budget_mb, 512);
        assert_eq!(clamped.cdn_threads, Some(64));
        assert_eq!(clamped.io_window_mb, Some(8));
        assert_eq!(clamped.custom_libraries, vec![r"D:\Lib"]);
        assert!(clamped.custom_cache_dir.is_none());
    }
}
