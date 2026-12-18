pub mod engine;
pub mod updater;

use engine::executor::{
    execute_file_plan, select_fast_verify_offsets, verify_file_chunks_parallel,
    verify_file_precondition, ExecutionConfig, FilePrecheck,
};
use engine::manifest::{
    DepotDiffInput, FileChangeKind, FileDryRunReport, FileManifestEntry, PatchDryRunReport,
};
use engine::planner::{build_file_plan, FilePatchPlan};
use engine::steam::{
    check_acf_writable, discover_installed_games_with_extra, find_running_game_processes,
    find_wal_files_bounded, free_space_for_path, is_steam_running, same_volume,
    set_active_wal_flag, update_appmanifest_acf, InstalledGame, SteamDiscoveryResult,
};
use engine::synthetic_test::{run_synthetic_crash_benchmark, SyntheticTestResult};
use engine::wal::PatchWal;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write as IoWrite};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use sysinfo::System;
use tauri::{AppHandle, Emitter};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static IS_PATCHING: AtomicBool = AtomicBool::new(false);
static ACTIVE_LOGIN_PID: Mutex<Option<u32>> = Mutex::new(None);
static LOG_LOCK: Mutex<()> = Mutex::new(());

fn format_utc_now() -> (String, String) {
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

fn runtime_log_path() -> PathBuf {
    app_data_dir().join("patchforge.log")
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
    if let Ok(user) = std::env::var("USERNAME") {
        let trimmed = user.trim();
        if trimmed.len() >= 2 {
            out = replace_case_insensitive(&out, &format!(r"\Users\{}\", trimmed), r"\Users\<USER>\");
            out = replace_case_insensitive(&out, &format!("/Users/{}/", trimmed), "/Users/<USER>/");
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

fn append_runtime_log(level: &str, msg: &str) {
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
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{}] [{}] {}", ts, level, clean);
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetThreadExecutionState(es_flags: u32) -> u32;
}

/// Prevents Windows sleep and locks the window close button while patching is active.
struct PatchSessionGuard;

impl PatchSessionGuard {
    fn try_acquire() -> Result<Self, String> {
        if IS_PATCHING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("A patch operation is already in progress.".to_string());
        }
        #[cfg(windows)]
        unsafe {
            SetThreadExecutionState(0x8000_0001);
        }
        Ok(Self)
    }
}

impl Drop for PatchSessionGuard {
    fn drop(&mut self) {
        IS_PATCHING.store(false, Ordering::SeqCst);
        #[cfg(windows)]
        unsafe {
            SetThreadExecutionState(0x8000_0000);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub ram_budget_mb: u64,
    pub full_verify: bool,
    pub fast_mode: bool,
    pub custom_libraries: Vec<String>,
    pub custom_cache_dir: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            ram_budget_mb: 2048,
            full_verify: false,
            fast_mode: false,
            custom_libraries: Vec::new(),
            custom_cache_dir: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemInfo {
    pub app_version: String,
    pub total_ram_mb: u64,
    pub logical_cpus: usize,
    pub sidecar_found: bool,
    pub sidecar_path: Option<String>,
    pub cache_dir: String,
    pub cache_free_bytes: u64,
    pub cache_used_bytes: u64,
    pub install_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SidecarEvent {
    #[serde(rename = "type")]
    event_type: String,
    payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlanBundle {
    app_id: u32,
    new_build_id: String,
    diffs: Vec<DepotDiffInput>,
}

fn app_data_dir() -> PathBuf {
    let dir = dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("PatchForge");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

fn load_settings_internal() -> AppSettings {
    let p = settings_path();
    let Ok(text) = std::fs::read_to_string(p) else {
        return AppSettings::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_settings_internal(settings: &AppSettings) -> Result<(), String> {
    let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(settings_path(), json).map_err(|e| e.to_string())
}

fn cache_root(settings: &AppSettings) -> PathBuf {
    if let Some(ref custom) = settings.custom_cache_dir {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let mut p = PathBuf::from(trimmed);
            let already_scoped = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("PatchForgeCache"))
                .unwrap_or(false);
            if !already_scoped {
                p = p.join("PatchForgeCache");
            }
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

/// Safely joins a manifest-relative path under `root`, rejecting traversal, drive prefixes,
/// NUL bytes, and rooted paths so an untrusted manifest cannot touch outside `install_root`.
pub fn safe_join_relative(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() || rel.contains('\0') {
        return Err("Empty or invalid relative path in manifest.".to_string());
    }
    let normalized = rel.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!("Manifest path cannot be rooted: {}", rel));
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

fn work_dir_for(app_id: u32, settings: &AppSettings) -> PathBuf {
    let base = cache_root(settings).join(format!("app_{}", app_id));
    let _ = std::fs::create_dir_all(&base);
    base
}

fn dir_size_bytes(path: &Path) -> u64 {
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

fn sidecar_command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn find_sidecar_exe() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let names: &[&str] = if cfg!(windows) {
        &[
            "SteamSidecar.exe",
            "SteamSidecar-x86_64-pc-windows-msvc.exe",
        ]
    } else {
        &["SteamSidecar", "SteamSidecar-x86_64-unknown-linux-gnu"]
    };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in names {
                candidates.push(dir.join(name));
            }
            candidates.push(dir.join("binaries").join(names[0]));
        }
    }
    for name in names {
        #[cfg(debug_assertions)]
        {
            candidates.push(PathBuf::from("binaries").join(name));
            candidates.push(PathBuf::from("src-tauri").join("binaries").join(name));
        }
        let _ = name;
    }

    candidates.into_iter().find(|p| p.is_file())
}

fn format_sidecar_failure(context: &str, exit_code: Option<i32>, stderr_text: &str) -> String {
    let tail = stderr_text.trim();
    if tail.is_empty() {
        format!(
            "{} (exit code {:?}). Ensure you are signed in and connected to Steam.",
            context, exit_code
        )
    } else {
        let short: String = tail.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        format!("{} (exit {:?}): {}", context, exit_code, short)
    }
}

fn run_sidecar_streaming<F>(
    mut child: Child,
    expected_terminal_event: &str,
    track_login_pid: bool,
    mut on_event: F,
) -> Result<Option<serde_json::Value>, String>
where
    F: FnMut(&SidecarEvent),
{
    if track_login_pid {
        if let Ok(mut guard) = ACTIVE_LOGIN_PID.lock() {
            *guard = Some(child.id());
        }
    }

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Sidecar stdout pipe unavailable".to_string())?;
    let stderr = child.stderr.take();

    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(se) = stderr {
            use std::io::Read;
            let _ = BufReader::new(se).read_to_string(&mut buf);
        }
        buf
    });

    let mut terminal_payload: Option<serde_json::Value> = None;
    let mut sidecar_err: Option<String> = None;

    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if let Ok(ev) = serde_json::from_str::<SidecarEvent>(&line) {
            if ev.event_type == "error" {
                let msg = ev
                    .payload
                    .as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| ev.payload.to_string());
                sidecar_err = Some(msg);
                let _ = child.kill();
                break;
            }
            if ev.event_type == expected_terminal_event {
                terminal_payload = Some(ev.payload.clone());
            }
            on_event(&ev);
        }
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if track_login_pid {
        if let Ok(mut guard) = ACTIVE_LOGIN_PID.lock() {
            *guard = None;
        }
    }

    if let Some(err) = sidecar_err {
        append_runtime_log("ERROR", &format!("Sidecar error: {}", err));
        return Err(err);
    }

    if !status.success() {
        let msg = format_sidecar_failure(
            "SteamSidecar exited with an error",
            status.code(),
            &stderr_text,
        );
        append_runtime_log("ERROR", &msg);
        return Err(msg);
    }

    if terminal_payload.is_none() {
        let msg = format_sidecar_failure(
            &format!("SteamSidecar exited without '{}' confirmation", expected_terminal_event),
            status.code(),
            &stderr_text,
        );
        append_runtime_log("ERROR", &msg);
        return Err(msg);
    }

    Ok(terminal_payload)
}

#[tauri::command]
fn get_steam_status() -> bool {
    is_steam_running()
}

#[tauri::command]
fn get_saved_steam_account() -> Option<String> {
    let p = app_data_dir().join("session.json");
    let text = std::fs::read_to_string(p).ok()?;
    let val: serde_json::Value = serde_json::from_str(&text).ok()?;
    val.get("AccountName")
        .or_else(|| val.get("accountName"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

#[tauri::command]
fn sign_out_steam() -> Result<(), String> {
    let p = app_data_dir().join("session.json");
    if p.exists() {
        std::fs::remove_file(p).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn get_settings() -> AppSettings {
    load_settings_internal()
}

#[tauri::command]
fn save_settings(settings: AppSettings) -> Result<AppSettings, String> {
    let mut cleaned = settings;
    cleaned.ram_budget_mb = cleaned.ram_budget_mb.clamp(512, 32768);
    cleaned.custom_libraries = cleaned
        .custom_libraries
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    save_settings_internal(&cleaned)?;
    Ok(cleaned)
}

#[tauri::command]
fn get_system_info() -> SystemInfo {
    let settings = load_settings_internal();
    let mut sys = System::new();
    sys.refresh_memory();
    let total_ram_mb = (sys.total_memory() / (1024 * 1024)).max(2048);
    let logical_cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let sidecar = find_sidecar_exe();
    let cache = cache_root(&settings);
    let cache_free_bytes = free_space_for_path(&cache);
    let cache_used_bytes = dir_size_bytes(&cache);

    SystemInfo {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        total_ram_mb,
        logical_cpus,
        sidecar_found: sidecar.is_some(),
        sidecar_path: sidecar.map(|p| p.to_string_lossy().to_string()),
        cache_dir: cache.to_string_lossy().to_string(),
        cache_free_bytes,
        cache_used_bytes,
        install_kind: updater::detect_install_kind().as_str().to_string(),
    }
}

#[tauri::command]
async fn pick_folder(title: Option<String>) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        {
            let prompt = title.unwrap_or_else(|| "Select Folder".to_string());
            let ps = "Add-Type -AssemblyName System.Windows.Forms; \
                $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
                $d.Description = $env:PATCHFORGE_DIALOG_TITLE; \
                $d.UseDescriptionForTitle = $true; \
                if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.SelectedPath }";
            let out = Command::new("powershell")
                .args(["-NoProfile", "-STA", "-Command", ps])
                .env("PATCHFORGE_DIALOG_TITLE", &prompt)
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| e.to_string())?;
            let selected = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if selected.is_empty() {
                Ok(None)
            } else {
                Ok(Some(selected))
            }
        }
        #[cfg(not(windows))]
        {
            let _ = title;
            Ok(None)
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err(format!("Path is not an existing directory: {}", path));
    }
    #[cfg(windows)]
    {
        Command::new("explorer")
            .arg(&p)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(&p).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&p)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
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

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    validate_release_url(&url)?;
    #[cfg(windows)]
    {
        Command::new("explorer")
            .arg(&url)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(&url).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&url)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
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

#[tauri::command]
fn clear_patch_cache() -> Result<u64, String> {
    if IS_PATCHING.load(Ordering::SeqCst) {
        return Err("Cannot clear patch cache while patching is active.".into());
    }
    let settings = load_settings_internal();
    let cache = cache_root(&settings);
    clear_patch_cache_in_dir(&cache)
}

#[tauri::command]
fn list_installed_games() -> SteamDiscoveryResult {
    let settings = load_settings_internal();
    let extra: Vec<PathBuf> = settings
        .custom_libraries
        .iter()
        .map(PathBuf::from)
        .collect();
    discover_installed_games_with_extra(&extra)
}

#[tauri::command]
async fn run_benchmark(size_mb: usize) -> Result<SyntheticTestResult, String> {
    tokio::task::spawn_blocking(move || run_synthetic_crash_benchmark(size_mb.clamp(8, 256)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn cancel_steam_qr_login() -> Result<(), String> {
    if let Ok(mut guard) = ACTIVE_LOGIN_PID.lock() {
        if let Some(pid) = guard.take() {
            #[cfg(windows)]
            {
                let _ = Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/F"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();
            }
            #[cfg(not(windows))]
            {
                let _ = Command::new("kill").args(["-9", &pid.to_string()]).output();
            }
        }
    }
    Ok(())
}

#[tauri::command]
async fn start_steam_qr_login(app: AppHandle) -> Result<serde_json::Value, String> {
    let _ = cancel_steam_qr_login();
    let sidecar = find_sidecar_exe().ok_or_else(|| {
        "SteamSidecar.exe not found next to PatchForge. Reinstall or build steam-sidecar."
            .to_string()
    })?;

    tokio::task::spawn_blocking(move || {
        let child = sidecar_command(&sidecar)
            .arg("login-qr")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn SteamSidecar: {}", e))?;

        let payload = run_sidecar_streaming(child, "login_success", true, |ev| {
            match ev.event_type.as_str() {
                "login_status" => {
                    let _ = app.emit("steam-login-status", &ev.payload);
                }
                "qr_url" => {
                    let _ = app.emit("steam-qr-url", &ev.payload);
                }
                "login_success" => {
                    let _ = app.emit("steam-login-success", &ev.payload);
                }
                _ => {}
            }
        })?;

        Ok(payload.unwrap_or_else(|| serde_json::json!({ "ok": false })))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn fetch_update_dry_run(
    app: AppHandle,
    game: InstalledGame,
    ram_budget_mb: u64,
) -> Result<PatchDryRunReport, String> {
    let sidecar = find_sidecar_exe().ok_or_else(|| {
        "SteamSidecar.exe not found next to PatchForge. Reinstall or build steam-sidecar."
            .to_string()
    })?;
    let settings = load_settings_internal();

    tokio::task::spawn_blocking(move || {
        let work_dir = work_dir_for(game.app_id, &settings);
        let plan_json_path = work_dir.join("plan_bundle.json");
        let _ = std::fs::remove_file(&plan_json_path);

        let depots_arg =
            serde_json::to_string(&game.installed_depots).map_err(|e| e.to_string())?;
        let branch = if game.branch.trim().is_empty() {
            "public".to_string()
        } else {
            game.branch.clone()
        };

        let _ = app.emit("dry-run-status", "Connecting to Steam & fetching depot manifests...");
        let child = sidecar_command(&sidecar)
            .arg("fetch-plan")
            .arg(game.app_id.to_string())
            .arg(depots_arg)
            .arg(&plan_json_path)
            .arg(&branch)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn SteamSidecar: {}", e))?;

        run_sidecar_streaming(child, "plan_ready", false, |ev| {
            if ev.event_type == "login_status" || ev.event_type == "plan_status" {
                let _ = app.emit("dry-run-status", &ev.payload);
            }
        })?;

        let bundle_str = std::fs::read_to_string(&plan_json_path)
            .map_err(|e| format!("Failed reading plan bundle: {}", e))?;
        let bundle: PlanBundle =
            serde_json::from_str(&bundle_str).map_err(|e| format!("Invalid plan JSON: {}", e))?;

        let install_root = Path::new(&game.full_install_path);
        let mut report = build_dry_run_report(
            game.app_id,
            game.build_id.clone(),
            bundle.new_build_id,
            &bundle.diffs,
            ram_budget_mb,
            install_root,
            &work_dir,
            &game.disabled_dlcs,
            &game.depot_dlc_app_ids,
        )?;
        if let Err(e) = check_acf_writable(Path::new(&game.acf_path)) {
            report.warnings.push(e.to_string());
        }
        append_runtime_log(
            "INFO",
            &format!(
                "DryRun app={} {}->{} files={} dl={}B shift={}B warnings={}",
                game.app_id,
                game.build_id,
                report.new_build_id,
                report.files.len(),
                report.total_download_compressed,
                report.total_shift_bytes,
                report.warnings.len()
            ),
        );
        Ok(report)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn is_disabled_absent_depot(
    app_id: u32,
    diff: &DepotDiffInput,
    install_root: &Path,
    disabled_dlcs: &[u32],
    depot_dlc_app_ids: &HashMap<u32, u32>,
) -> Option<u32> {
    if disabled_dlcs.is_empty() {
        return None;
    }
    let dlc_app_id = depot_dlc_app_ids
        .get(&diff.depot_id)
        .copied()
        .or(diff.key_app_id)
        .filter(|&id| id != 0 && id != app_id)?;
    if !disabled_dlcs.contains(&dlc_app_id) {
        return None;
    }
    let any_file_present = diff
        .new_manifest
        .files
        .iter()
        .filter(|f| !f.is_directory())
        .any(|f| {
            safe_join_relative(install_root, &f.filename)
                .map(|p| p.exists())
                .unwrap_or(false)
        });
    if any_file_present {
        None
    } else {
        Some(dlc_app_id)
    }
}

fn resolve_effective_old_file<'a>(
    install_root: &Path,
    filename: &str,
    old_f: Option<&'a FileManifestEntry>,
) -> Result<(Option<&'a FileManifestEntry>, bool), String> {
    let target_path = safe_join_relative(install_root, filename)?;
    if old_f.is_some() && !target_path.exists() && !PatchWal::wal_path_for(&target_path).exists() {
        Ok((None, true))
    } else {
        Ok((old_f, false))
    }
}

fn build_dry_run_report(
    app_id: u32,
    old_build_id: String,
    new_build_id: String,
    diffs: &[DepotDiffInput],
    ram_budget_mb: u64,
    install_root: &Path,
    cache_dir: &Path,
    disabled_dlcs: &[u32],
    depot_dlc_app_ids: &HashMap<u32, u32>,
) -> Result<PatchDryRunReport, String> {
    let ram_budget = ram_budget_mb * 1024 * 1024;
    let mut file_reports: Vec<FileDryRunReport> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut missing_repaired_files: Vec<String> = Vec::new();

    let mut total_dl_c = 0u64;
    let mut total_dl_u = 0u64;
    let mut total_shift = 0u64;
    let mut total_unchanged = 0u64;
    let mut steam_staging = 0u64;
    let mut peak_ram = 0u64;
    let mut max_disk_spill = 0u64;

    let mut deleted_file_count = 0usize;
    let mut added_file_count = 0usize;
    let mut modified_file_count = 0usize;
    let mut net_delta: i128 = 0;

    let mut sorted_diffs: Vec<&DepotDiffInput> = diffs.iter().collect();
    sorted_diffs.sort_by_key(|d| d.depot_id);

    for diff in sorted_diffs {
        if let Some(dlc_id) =
            is_disabled_absent_depot(app_id, diff, install_root, disabled_dlcs, depot_dlc_app_ids)
        {
            warnings.push(format!(
                "Depot {} (DLC {}) is disabled in Steam and not present on disk — skipped.",
                diff.depot_id, dlc_id
            ));
            continue;
        }

        if diff.old_manifest_missing {
            warnings.push(format!(
                "Depot {}: previous build manifest was unavailable from Steam CDN — changed files in this depot will download directly instead of shifting old chunks.",
                diff.depot_id
            ));
        }

        let old_map: HashMap<&str, _> = diff
            .old_manifest
            .as_ref()
            .map(|m| m.files.iter().map(|f| (f.filename.as_str(), f)).collect())
            .unwrap_or_default();

        let new_names: HashSet<&str> = diff
            .new_manifest
            .files
            .iter()
            .map(|f| f.filename.as_str())
            .collect();

        for new_f in &diff.new_manifest.files {
            if new_f.is_directory() {
                continue;
            }
            let raw_old_f = old_map.get(new_f.filename.as_str()).copied();
            let (effective_old_f, was_missing_on_disk) =
                resolve_effective_old_file(install_root, &new_f.filename, raw_old_f)?;
            if was_missing_on_disk {
                missing_repaired_files.push(new_f.filename.clone());
            }

            let old_sz = if was_missing_on_disk {
                0
            } else {
                effective_old_f.map(|f| f.total_size).unwrap_or(0) as i128
            };
            let file_delta = (new_f.total_size as i128) - old_sz;

            let mut plan = build_file_plan(effective_old_f, new_f, ram_budget, 120);
            if was_missing_on_disk {
                plan.report.status = FileChangeKind::Repair;
            }
            let r = &plan.report;
            let changed = effective_old_f.is_none()
                || r.download_bytes_uncompressed > 0
                || r.shift_bytes > 0
                || file_delta != 0;

            if changed {
                net_delta += file_delta;
                match r.status {
                    FileChangeKind::Added | FileChangeKind::Repair => added_file_count += 1,
                    FileChangeKind::Modified | FileChangeKind::Truncated => {
                        modified_file_count += 1
                    }
                    FileChangeKind::Deleted => deleted_file_count += 1,
                }
                steam_staging = steam_staging.saturating_add(r.new_size);
                total_dl_c = total_dl_c.saturating_add(r.download_bytes_compressed);
                total_dl_u = total_dl_u.saturating_add(r.download_bytes_uncompressed);
                total_shift = total_shift.saturating_add(r.shift_bytes);
                total_unchanged = total_unchanged.saturating_add(r.unchanged_bytes);
                peak_ram = peak_ram.max(r.ram_scratch_peak_bytes);
                max_disk_spill = max_disk_spill.max(r.disk_spill_bytes);
                file_reports.push(plan.report);
            }
        }

        if let Some(old_m) = &diff.old_manifest {
            for old_f in &old_m.files {
                if old_f.is_directory() || new_names.contains(old_f.filename.as_str()) {
                    continue;
                }
                let exists_on_disk = safe_join_relative(install_root, &old_f.filename)
                    .map(|p| p.exists())
                    .unwrap_or(false);
                deleted_file_count += 1;
                if exists_on_disk {
                    net_delta -= old_f.total_size as i128;
                }
                file_reports.push(FileDryRunReport {
                    filename: old_f.filename.clone(),
                    status: FileChangeKind::Deleted,
                    old_size: old_f.total_size,
                    new_size: 0,
                    unchanged_bytes: 0,
                    shift_bytes: 0,
                    download_bytes_compressed: 0,
                    download_bytes_uncompressed: 0,
                    extent_count: 0,
                    raw_move_chunk_count: 0,
                    cycle_spills: 0,
                    ram_scratch_peak_bytes: 0,
                    disk_spill_bytes: 0,
                    block_map: vec![],
                });
            }
        }
    }

    if !missing_repaired_files.is_empty() {
        if missing_repaired_files.len() == 1 {
            warnings.push(format!(
                "Existing file missing on disk ({}) — PatchForge will download a clean copy from Steam CDN instead of shifting in-place.",
                missing_repaired_files[0]
            ));
        } else {
            warnings.push(format!(
                "{} existing files missing on disk (first: {}) — PatchForge will download clean copies from Steam CDN instead of shifting in-place.",
                missing_repaired_files.len(),
                missing_repaired_files[0]
            ));
        }
    }

    let wal_window = 32 * 1024 * 1024u64;
    let growth = net_delta.max(0) as u64;
    let patchforge_peak = total_dl_u
        .saturating_add(wal_window)
        .saturating_add(max_disk_spill)
        .saturating_add(growth);

    let target_drive_free_bytes = free_space_for_path(install_root);
    let cache_drive_free_bytes = free_space_for_path(cache_dir);
    let target_needed = wal_window.saturating_add(max_disk_spill).saturating_add(growth);

    if same_volume(install_root, cache_dir) {
        let combined_needed = total_dl_u.saturating_add(target_needed);
        if target_drive_free_bytes > 0 && target_drive_free_bytes < combined_needed {
            warnings.push(format!(
                "Low free space on shared game + cache drive ({:.2} GB free; at least {:.2} GB needed for chunks + WAL + growth).",
                target_drive_free_bytes as f64 / 1_073_741_824.0,
                combined_needed as f64 / 1_073_741_824.0
            ));
        }
    } else {
        if target_drive_free_bytes > 0 && target_drive_free_bytes < target_needed {
            warnings.push(format!(
                "Low free space on game drive ({:.2} GB free; at least {:.2} GB needed for in-place shift + growth).",
                target_drive_free_bytes as f64 / 1_073_741_824.0,
                target_needed as f64 / 1_073_741_824.0
            ));
        }
        if cache_drive_free_bytes > 0 && cache_drive_free_bytes < total_dl_u {
            warnings.push(format!(
                "Low free space on chunk cache drive ({:.2} GB free; {:.2} GB uncompressed diff chunks needed).",
                cache_drive_free_bytes as f64 / 1_073_741_824.0,
                total_dl_u as f64 / 1_073_741_824.0
            ));
        }
    }

    file_reports.sort_by(|a, b| {
        b.new_size
            .max(b.old_size)
            .cmp(&a.new_size.max(a.old_size))
    });

    Ok(PatchDryRunReport {
        app_id,
        old_build_id,
        new_build_id,
        total_download_compressed: total_dl_c,
        total_download_uncompressed: total_dl_u,
        total_shift_bytes: total_shift,
        total_unchanged_bytes: total_unchanged,
        steam_traditional_staging_bytes: steam_staging,
        patchforge_peak_extra_disk_bytes: patchforge_peak,
        ram_scratch_peak_bytes: peak_ram,
        deleted_file_count,
        added_file_count,
        modified_file_count,
        net_size_delta_bytes: net_delta.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
        target_drive_free_bytes,
        cache_drive_free_bytes,
        warnings,
        files: file_reports,
    })
}

fn ensure_no_blocking_processes(install_root: &Path, game_name: &str) -> Result<(), String> {
    if is_steam_running() {
        return Err("Steam is currently running. Exit Steam from the system tray before patching.".into());
    }
    let running_game = find_running_game_processes(install_root);
    if !running_game.is_empty() {
        return Err(format!(
            "{} is currently running ({}). Close the game completely before patching.",
            game_name,
            running_game.join(", ")
        ));
    }
    Ok(())
}

#[tauri::command]
async fn execute_live_patch(
    app: AppHandle,
    game: InstalledGame,
    ram_budget_mb: u64,
    full_verify: bool,
    fast_mode: bool,
) -> Result<String, String> {
    let install_root = PathBuf::from(&game.full_install_path);
    ensure_no_blocking_processes(&install_root, &game.name)?;
    check_acf_writable(Path::new(&game.acf_path)).map_err(|e| e.to_string())?;

    let sidecar = find_sidecar_exe().ok_or_else(|| {
        "SteamSidecar.exe not found next to PatchForge. Reinstall or build steam-sidecar."
            .to_string()
    })?;
    let settings = load_settings_internal();

    tokio::task::spawn_blocking(move || {
        let _guard = PatchSessionGuard::try_acquire()?;

        let work_dir = work_dir_for(game.app_id, &settings);
        let plan_json_path = work_dir.join("plan_bundle.json");
        let chunk_cache = work_dir.join("chunks");
        std::fs::create_dir_all(&chunk_cache).map_err(|e| e.to_string())?;

        let bundle_str = std::fs::read_to_string(&plan_json_path)
            .map_err(|_| "Run Pre-Flight Dry Run first to fetch the latest manifests.".to_string())?;
        let bundle: PlanBundle =
            serde_json::from_str(&bundle_str).map_err(|e| format!("Invalid plan JSON: {}", e))?;

        if bundle.app_id != game.app_id {
            return Err(format!(
                "Stale plan bundle belongs to AppID {}, not {}. Run Pre-Flight Dry Run again.",
                bundle.app_id, game.app_id
            ));
        }

        let config = ExecutionConfig {
            io_window_bytes: if fast_mode {
                128 * 1024 * 1024
            } else {
                32 * 1024 * 1024
            },
            ram_budget_bytes: ram_budget_mb * 1024 * 1024,
            enable_wal: !fast_mode,
            simulate_crash_after_op: None,
        };

        let mut sorted_diffs: Vec<&DepotDiffInput> = bundle.diffs.iter().collect();
        sorted_diffs.sort_by_key(|d| d.depot_id);

        let branch = if game.branch.trim().is_empty() {
            "public".to_string()
        } else {
            game.branch.clone()
        };

        struct PendingFileTask<'a> {
            depot_id: u32,
            key_app_id: u32,
            manifest_id: &'a str,
            target_path: PathBuf,
            new_f: &'a FileManifestEntry,
            plan: FilePatchPlan,
        }

        let mut file_tasks: Vec<PendingFileTask> = Vec::new();
        let mut dirs_to_create: Vec<PathBuf> = Vec::new();
        let mut files_to_delete: Vec<(PathBuf, u64)> = Vec::new();
        let mut updated_depots: HashMap<u32, (String, u64)> = HashMap::new();
        for (k, v) in &game.installed_depots {
            updated_depots.insert(*k, (v.clone(), 0));
        }
        let mut size_delta: i128 = 0;
        let mut already_up_to_date_count = 0usize;

        let _ = app.emit("patch-status", "Checking game files before downloading...");

        for diff in &sorted_diffs {
            if let Some(dlc_id) = is_disabled_absent_depot(
                game.app_id,
                diff,
                &install_root,
                &game.disabled_dlcs,
                &game.depot_dlc_app_ids,
            ) {
                append_runtime_log(
                    "INFO",
                    &format!(
                        "Skipping disabled absent DLC depot {} (dlcappid={})",
                        diff.depot_id, dlc_id
                    ),
                );
                continue;
            }

            let depot_total_size: u64 = diff
                .new_manifest
                .files
                .iter()
                .filter(|f| !f.is_directory())
                .map(|f| f.total_size)
                .sum();
            updated_depots.insert(
                diff.depot_id,
                (diff.new_manifest.manifest_id.clone(), depot_total_size),
            );

            let old_map: HashMap<&str, _> = diff
                .old_manifest
                .as_ref()
                .map(|m| m.files.iter().map(|f| (f.filename.as_str(), f)).collect())
                .unwrap_or_default();

            let new_names: HashSet<&str> = diff
                .new_manifest
                .files
                .iter()
                .map(|f| f.filename.as_str())
                .collect();

            for new_f in &diff.new_manifest.files {
                if new_f.is_directory() {
                    dirs_to_create.push(safe_join_relative(&install_root, &new_f.filename)?);
                    continue;
                }
                if new_f.is_symlink() {
                    continue;
                }
                let target_path = safe_join_relative(&install_root, &new_f.filename)?;
                let raw_old_f = old_map.get(new_f.filename.as_str()).copied();
                let old_sz = raw_old_f.map(|f| f.total_size).unwrap_or(0) as i128;
                size_delta += (new_f.total_size as i128) - old_sz;

                let (effective_old_f, was_missing) =
                    resolve_effective_old_file(&install_root, &new_f.filename, raw_old_f)?;
                if was_missing {
                    append_runtime_log(
                        "WARN",
                        &format!(
                            "Source file missing on disk ({}); switching to clean CDN download.",
                            new_f.filename
                        ),
                    );
                }

                let plan = build_file_plan(effective_old_f, new_f, config.ram_budget_bytes, 30);
                let needs_work = effective_old_f.is_none()
                    || !plan.ops.is_empty()
                    || !plan.downloads.is_empty()
                    || plan.old_size != plan.new_size;

                if !needs_work {
                    continue;
                }

                let needs_existing_file =
                    !plan.ops.is_empty() || plan.report.unchanged_bytes > 0;
                match verify_file_precondition(
                    &target_path,
                    effective_old_f,
                    new_f,
                    needs_existing_file,
                )
                .map_err(|e| e.to_string())?
                {
                    FilePrecheck::AlreadyUpToDate => {
                        already_up_to_date_count += 1;
                    }
                    FilePrecheck::MismatchedSource(reason) => {
                        append_runtime_log("ERROR", &format!("Precheck aborted: {}", reason));
                        return Err(reason);
                    }
                    FilePrecheck::ReadyToPatch => {
                        file_tasks.push(PendingFileTask {
                            depot_id: diff.depot_id,
                            key_app_id: diff.key_app_id.unwrap_or(game.app_id),
                            manifest_id: &diff.new_manifest.manifest_id,
                            target_path,
                            new_f,
                            plan,
                        });
                    }
                }
            }

            if let Some(old_m) = &diff.old_manifest {
                for old_f in &old_m.files {
                    if old_f.is_directory() || new_names.contains(old_f.filename.as_str()) {
                        continue;
                    }
                    let p = safe_join_relative(&install_root, &old_f.filename)?;
                    if p.exists() {
                        files_to_delete.push((p, old_f.total_size));
                    }
                    size_delta -= old_f.total_size as i128;
                }
            }
        }

        if already_up_to_date_count > 0 {
            append_runtime_log(
                "INFO",
                &format!(
                    "Precheck skipped {} file(s) already matching target build.",
                    already_up_to_date_count
                ),
            );
        }

        // Compute remaining download & disk-space requirements strictly from actionable tasks
        let mut unique_dl_sizes: HashMap<String, u64> = HashMap::new();
        let mut max_disk_spill = 0u64;
        for t in &file_tasks {
            max_disk_spill = max_disk_spill.max(t.plan.report.disk_spill_bytes);
            for c in &t.plan.downloads {
                unique_dl_sizes
                    .entry(c.sha1.to_ascii_lowercase())
                    .or_insert(c.uncompressed_len);
            }
        }
        let total_dl_uncompressed: u64 = unique_dl_sizes.values().copied().sum();
        let target_drive_free_bytes = free_space_for_path(&install_root);
        let cache_drive_free_bytes = free_space_for_path(&work_dir);

        let growth = size_delta.max(0) as u64;
        let wal_overhead = if fast_mode { 0 } else { 32 * 1024 * 1024u64 };
        let target_needed = wal_overhead
            .saturating_add(max_disk_spill)
            .saturating_add(growth);
        let headroom = 64 * 1024 * 1024u64;

        if same_volume(&install_root, &work_dir) {
            let combined_needed = total_dl_uncompressed
                .saturating_add(target_needed)
                .saturating_add(headroom);
            if target_drive_free_bytes > 0 && target_drive_free_bytes < combined_needed {
                return Err(format!(
                    "Not enough free space on shared game + cache drive ({:.2} GB free, {:.2} GB required for diff chunks + WAL + growth).",
                    target_drive_free_bytes as f64 / 1_073_741_824.0,
                    combined_needed as f64 / 1_073_741_824.0
                ));
            }
        } else {
            if cache_drive_free_bytes > 0 && cache_drive_free_bytes < total_dl_uncompressed {
                return Err(format!(
                    "Not enough free space in chunk cache ({}) — {:.2} GB free, {:.2} GB required.",
                    work_dir.display(),
                    cache_drive_free_bytes as f64 / 1_073_741_824.0,
                    total_dl_uncompressed as f64 / 1_073_741_824.0
                ));
            }
            let target_req = target_needed.saturating_add(headroom);
            if target_drive_free_bytes > 0 && target_drive_free_bytes < target_req {
                return Err(format!(
                    "Not enough free space on game drive ({}) — {:.2} GB free, {:.2} GB required.",
                    install_root.display(),
                    target_drive_free_bytes as f64 / 1_073_741_824.0,
                    target_req as f64 / 1_073_741_824.0
                ));
            }
        }

        let cdn_threads = if fast_mode { "32" } else { "16" };
        append_runtime_log(
            "INFO",
            &format!(
                "Patch start app={} files={} skipped_uptodate={} fast={} dl={}B",
                game.app_id,
                file_tasks.len(),
                already_up_to_date_count,
                fast_mode,
                total_dl_uncompressed
            ),
        );

        // Phase 1: Download only the changed chunks per depot
        let _ = app.emit(
            "patch-status",
            format!("Downloading diff chunks ({} CDN threads)...", cdn_threads),
        );

        let total_dl_bytes = total_dl_uncompressed.max(1);
        let mut completed_dl_before_depot = 0u64;

        let mut depot_order: Vec<u32> = Vec::new();
        let mut depot_downloads: HashMap<u32, (u32, &str, HashSet<String>, u64)> = HashMap::new();
        for task in &file_tasks {
            if task.plan.downloads.is_empty() {
                continue;
            }
            let entry = depot_downloads.entry(task.depot_id).or_insert_with(|| {
                depot_order.push(task.depot_id);
                (task.key_app_id, task.manifest_id, HashSet::new(), 0)
            });
            for c in &task.plan.downloads {
                if entry.2.insert(c.sha1.to_ascii_lowercase()) {
                    entry.3 = entry.3.saturating_add(c.uncompressed_len);
                }
            }
        }

        for depot_id in depot_order {
            if let Some((key_app_id, manifest_id, needed_hashes, depot_dl_bytes)) =
                depot_downloads.remove(&depot_id)
            {
                if needed_hashes.is_empty() {
                    continue;
                }
                let req_list_path = work_dir.join(format!("chunks_{}.json", depot_id));
                let hash_vec: Vec<String> = needed_hashes.into_iter().collect();
                std::fs::write(&req_list_path, serde_json::to_string(&hash_vec).unwrap())
                    .map_err(|e| e.to_string())?;

                let child = sidecar_command(&sidecar)
                    .arg("download-chunks")
                    .arg(game.app_id.to_string())
                    .arg(depot_id.to_string())
                    .arg(manifest_id)
                    .arg(&req_list_path)
                    .arg(&chunk_cache)
                    .arg(cdn_threads)
                    .arg(key_app_id.to_string())
                    .arg(&branch)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("Failed spawning chunk downloader: {}", e))?;

                let dl_started = Instant::now();
                run_sidecar_streaming(child, "download_complete", false, |ev| {
                    if ev.event_type == "download_progress" {
                        let done = ev.payload.get("done").and_then(|v| v.as_u64()).unwrap_or(0);
                        let depot_total = ev
                            .payload
                            .get("total")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(depot_dl_bytes);
                        let elapsed_s = dl_started.elapsed().as_secs_f64().max(0.05);
                        let speed_mb_s = (done as f64 / (1024.0 * 1024.0)) / elapsed_s;
                        let overall_done = completed_dl_before_depot.saturating_add(done);
                        let overall_total = total_dl_bytes.max(overall_done);
                        let _ = app.emit(
                            "patch-download-progress",
                            serde_json::json!({
                                "done": overall_done,
                                "total": overall_total,
                                "depotDone": done,
                                "depotTotal": depot_total,
                                "speedMbS": speed_mb_s,
                            }),
                        );
                    }
                })
                .map_err(|e| {
                    append_runtime_log("ERROR", &format!("Download depot {} failed: {}", depot_id, e));
                    e
                })?;
                completed_dl_before_depot = completed_dl_before_depot.saturating_add(depot_dl_bytes);
            }
        }

        // Re-check that user didn't open Steam or the game during download before mutating disk
        ensure_no_blocking_processes(&install_root, &game.name)?;

        for dir_path in dirs_to_create {
            let _ = std::fs::create_dir_all(dir_path);
        }

        // Mark WAL index active while mutating files if WAL is enabled
        if !fast_mode {
            set_active_wal_flag(&install_root, true);
        }

        let total_files = file_tasks.len();
        let overall_shift_total: u64 = file_tasks
            .iter()
            .map(|t| {
                t.plan
                    .report
                    .shift_bytes
                    .saturating_add(t.plan.report.download_bytes_uncompressed)
                    .max(1)
            })
            .sum::<u64>()
            .max(1);
        let mut overall_shift_done = 0u64;
        let shift_started = Instant::now();

        // Phase 2 & 3: In-Place Shift (+ Verify)
        for (file_idx, task) in file_tasks.iter().enumerate() {
            let new_f = task.new_f;
            let plan = &task.plan;
            let target_path = &task.target_path;
            let file_work = plan
                .report
                .shift_bytes
                .saturating_add(plan.report.download_bytes_uncompressed)
                .max(1);

            let fname = new_f.filename.clone();
            let app_clone = app.clone();
            let mode_tag = if fast_mode { "TURBO 128MB" } else { "WAL Safe" };
            let _ = app.emit(
                "patch-status",
                format!(
                    "Shifting in-place ({}, {}/{}): {}",
                    mode_tag,
                    file_idx + 1,
                    total_files,
                    fname
                ),
            );

            let base_overall = overall_shift_done;
            execute_file_plan(
                target_path,
                plan,
                &new_f.sha1,
                &config,
                |chunk| {
                    let p = chunk_cache.join(format!("{}.chunk", chunk.sha1.to_ascii_lowercase()));
                    std::fs::read(&p)
                        .map_err(|e| anyhow::anyhow!("Missing downloaded chunk {:?}: {}", p, e))
                },
                |done, total| {
                    let current_overall = base_overall.saturating_add(done);
                    let elapsed_s = shift_started.elapsed().as_secs_f64().max(0.05);
                    let speed_mb_s = (current_overall as f64 / (1024.0 * 1024.0)) / elapsed_s;
                    let _ = app_clone.emit(
                        "patch-progress",
                        serde_json::json!({
                            "file": fname,
                            "done": done,
                            "total": total,
                            "fileIndex": file_idx + 1,
                            "fileCount": total_files,
                            "overallDone": current_overall,
                            "overallTotal": overall_shift_total,
                            "speedMbS": speed_mb_s,
                        }),
                    );
                },
            )
            .map_err(|e| {
                append_runtime_log("ERROR", &format!("Shift failed {}: {}", new_f.filename, e));
                e.to_string()
            })?;

            overall_shift_done = overall_shift_done.saturating_add(file_work);

            if !fast_mode || full_verify {
                let _ = app.emit("patch-status", format!("Verifying SHA-1: {}", new_f.filename));
                let verify_offsets: Option<Vec<u64>> = if full_verify {
                    None
                } else {
                    select_fast_verify_offsets(plan, new_f)
                };
                let bad =
                    verify_file_chunks_parallel(target_path, new_f, verify_offsets.as_deref())
                        .map_err(|e| e.to_string())?;
                if !bad.is_empty() {
                    let err = format!(
                        "Verification failed for {}: {} bad chunks (run Steam Verify Integrity).",
                        new_f.filename,
                        bad.len()
                    );
                    append_runtime_log("ERROR", &err);
                    return Err(err);
                }
            }
        }

        // Delete removed files from old manifest
        for (del_path, _) in &files_to_delete {
            let _ = std::fs::remove_file(del_path);
        }

        set_active_wal_flag(&install_root, false);

        // Phase 4: Sync Steam's appmanifest_*.acf and clear residuals
        let _ = app.emit("patch-status", "Syncing Steam manifest & clearing queue...");
        let updated_size = (game.size_on_disk as i128 + size_delta).max(0) as u64;
        update_appmanifest_acf(
            Path::new(&game.acf_path),
            &bundle.new_build_id,
            &updated_depots,
            updated_size,
        )
        .map_err(|e| e.to_string())?;

        let _ = std::fs::remove_dir_all(&chunk_cache);
        let _ = std::fs::remove_file(&plan_json_path);

        let success_msg = format!(
            "Successfully patched {} to build {} in-place{}!",
            game.name,
            bundle.new_build_id,
            if fast_mode { " (Turbo Mode)" } else { "" }
        );
        append_runtime_log("INFO", &success_msg);
        Ok(success_msg)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticExportResult {
    pub path: String,
    pub preview: String,
}

fn build_diagnostic_report_text(
    game: Option<&InstalledGame>,
    activity_log: &[String],
    last_error: Option<&str>,
) -> String {
    let settings = load_settings_internal();
    let sys_info = get_system_info();
    let discovery = list_installed_games();
    let saved_account = get_saved_steam_account();
    let (utc_ts, _) = format_utc_now();

    let mut lines: Vec<String> = Vec::new();
    lines.push("======================================================================".into());
    lines.push(format!("PatchForge for Steam v{} Diagnostic Report (Generated {})", sys_info.app_version, utc_ts));
    lines.push("NOTE: Steam login tokens, passwords, SteamID64 LastOwner, and local usernames are redacted.".into());
    lines.push("======================================================================".into());
    lines.push(String::new());

    lines.push("[System]".into());
    lines.push(format!("OS / Arch        : {} / {}", std::env::consts::OS, std::env::consts::ARCH));
    lines.push(format!("RAM / Threads    : {} MB / {}", sys_info.total_ram_mb, sys_info.logical_cpus));
    lines.push(format!("RAM Pool Setting : {} MB (fast_mode={}, full_verify={})", settings.ram_budget_mb, settings.fast_mode, settings.full_verify));
    lines.push(format!("Sidecar Ready    : {} ({})", sys_info.sidecar_found, sys_info.sidecar_path.as_deref().unwrap_or("none")));
    lines.push(format!("Cache Directory  : {} ({:.2} GB free, {:.2} MB used)", sys_info.cache_dir, sys_info.cache_free_bytes as f64 / 1_073_741_824.0, sys_info.cache_used_bytes as f64 / 1_048_576.0));
    lines.push(format!("Steam Running    : {}", is_steam_running()));
    lines.push(format!("Steam Session    : {}", if saved_account.is_some() { "present" } else { "none" }));
    lines.push(String::new());

    lines.push(format!("[Steam Libraries ({})]", discovery.libraries.len()));
    for lib in &discovery.libraries {
        let free = free_space_for_path(Path::new(lib)) as f64 / 1_073_741_824.0;
        lines.push(format!("- {} ({:.2} GB free)", lib, free));
    }
    lines.push(String::new());

    if let Some(err) = last_error {
        if !err.trim().is_empty() {
            lines.push("[Last UI Error]".into());
            lines.push(err.trim().to_string());
            lines.push(String::new());
        }
    }

    if let Some(g) = game {
        lines.push("[Selected Game]".into());
        lines.push(format!("AppID / Name     : {} / {}", g.app_id, g.name));
        lines.push(format!("Install Path     : {}", g.full_install_path));
        lines.push(format!("ACF Path         : {}", g.acf_path));
        lines.push(format!("Build / State    : {} / StateFlags={} / Branch={}", g.build_id, g.state_flags, g.branch));
        lines.push(format!("Pending WAL Flag : {}", g.has_pending_wal));
        lines.push(format!("DisabledDLCs     : {:?}", g.disabled_dlcs));
        lines.push(format!("InstalledDepots  : {:?}", g.installed_depots));
        lines.push(format!("Depot DLC Map    : {:?}", g.depot_dlc_app_ids));
        lines.push(String::new());

        let install_root = Path::new(&g.full_install_path);
        if install_root.exists() {
            let wal_files = find_wal_files_bounded(install_root, 5, 2500);
            lines.push(format!("[Pending WAL Files ({})]", wal_files.len()));
            for w in wal_files.iter().take(20) {
                lines.push(format!("- {}", w.display()));
            }
            lines.push(String::new());
        }

        if let Ok(acf_text) = std::fs::read_to_string(&g.acf_path) {
            lines.push("[Sanitized appmanifest_*.acf]".into());
            lines.push(acf_text);
            lines.push(String::new());
        }

        let work_dir = work_dir_for(g.app_id, &settings);
        let plan_path = work_dir.join("plan_bundle.json");
        if let Ok(bundle_str) = std::fs::read_to_string(&plan_path) {
            if let Ok(bundle) = serde_json::from_str::<PlanBundle>(&bundle_str) {
                lines.push(format!(
                    "[Last Plan Bundle: AppID={} NewBuild={} Depots={}]",
                    bundle.app_id,
                    bundle.new_build_id,
                    bundle.diffs.len()
                ));
                for diff in &bundle.diffs {
                    let old_count = diff.old_manifest.as_ref().map(|m| m.files.len()).unwrap_or(0);
                    lines.push(format!(
                        "- Depot {} (key_app_id={:?}, old_missing={}, old_files={}, new_files={}, new_manifest={})",
                        diff.depot_id,
                        diff.key_app_id,
                        diff.old_manifest_missing,
                        old_count,
                        diff.new_manifest.files.len(),
                        diff.new_manifest.manifest_id
                    ));
                    let old_map: HashMap<&str, u64> = diff
                        .old_manifest
                        .as_ref()
                        .map(|m| m.files.iter().map(|f| (f.filename.as_str(), f.total_size)).collect())
                        .unwrap_or_default();
                    let mut anomaly_count = 0usize;
                    for nf in &diff.new_manifest.files {
                        if nf.is_directory() {
                            continue;
                        }
                        if let Ok(p) = safe_join_relative(install_root, &nf.filename) {
                            let old_sz = old_map.get(nf.filename.as_str()).copied();
                            if !p.exists() && old_sz.is_some() {
                                if anomaly_count < 40 {
                                    lines.push(format!(
                                        "    [MISSING_ON_DISK] {} (old_size={:?}, new_size={})",
                                        nf.filename, old_sz, nf.total_size
                                    ));
                                }
                                anomaly_count += 1;
                            } else if let Ok(meta) = std::fs::metadata(&p) {
                                let disk_sz = meta.len();
                                if let Some(os) = old_sz {
                                    if disk_sz != os && disk_sz != nf.total_size {
                                        if anomaly_count < 40 {
                                            lines.push(format!(
                                                "    [SIZE_MISMATCH] {} (disk={}, old={}, new={})",
                                                nf.filename, disk_sz, os, nf.total_size
                                            ));
                                        }
                                        anomaly_count += 1;
                                    }
                                }
                            }
                        }
                    }
                    if anomaly_count > 40 {
                        lines.push(format!("    ... and {} more anomalous file(s)", anomaly_count - 40));
                    }
                }
                lines.push(String::new());
            }
        }
    }

    if !activity_log.is_empty() {
        lines.push(format!("[UI Activity Log ({} entries)]", activity_log.len().min(200)));
        for entry in activity_log.iter().take(200) {
            lines.push(entry.clone());
        }
        lines.push(String::new());
    }

    if let Ok(runtime_log) = std::fs::read_to_string(runtime_log_path()) {
        let tail: Vec<&str> = runtime_log.lines().rev().take(120).collect();
        if !tail.is_empty() {
            lines.push("[Runtime Log (patchforge.log tail)]".into());
            for line in tail.into_iter().rev() {
                lines.push(line.to_string());
            }
            lines.push(String::new());
        }
    }

    sanitize_diagnostic_text(&lines.join("\n"), saved_account.as_deref())
}

#[tauri::command]
fn export_diagnostic_report(
    game: Option<InstalledGame>,
    activity_log: Vec<String>,
    last_error: Option<String>,
) -> Result<DiagnosticExportResult, String> {
    let (_, ts_compact) = format_utc_now();
    let diag_dir = app_data_dir().join("diagnostics");
    std::fs::create_dir_all(&diag_dir).map_err(|e| e.to_string())?;
    let out_path = diag_dir.join(format!("PatchForge-Diagnostics-{}.txt", ts_compact));
    let report = build_diagnostic_report_text(game.as_ref(), &activity_log, last_error.as_deref());
    std::fs::write(&out_path, &report).map_err(|e| e.to_string())?;

    #[cfg(windows)]
    {
        let _ = Command::new("explorer")
            .arg(format!("/select,{}", out_path.display()))
            .spawn();
    }

    let preview: String = report.lines().take(25).collect::<Vec<_>>().join("\n");
    Ok(DiagnosticExportResult {
        path: out_path.to_string_lossy().to_string(),
        preview,
    })
}

#[tauri::command]
fn clear_steam_update_queue(game: InstalledGame) -> Result<String, String> {
    let removed = engine::steam::clear_steam_queue_only(Path::new(&game.acf_path))
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "Cleared Steam update queue for {} (removed {} residual staging item(s)). You can reopen Steam now.",
        game.name, removed
    ))
}

#[tauri::command]
async fn install_app_update(app: AppHandle) -> Result<updater::UpdateLaunchResult, String> {
    if IS_PATCHING.load(Ordering::SeqCst) {
        return Err("Cannot update PatchForge while a game patch is in progress.".to_string());
    }
    let _ = cancel_steam_qr_login();
    tokio::task::spawn_blocking(move || updater::run_in_app_update(app))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn cancel_app_update() {
    updater::cancel_active_update();
}

#[tauri::command]
fn take_last_update_error() -> Option<String> {
    updater::take_last_update_error()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|_app| {
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(5));
                updater::cleanup_stale_staging_dirs();
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if IS_PATCHING.load(Ordering::SeqCst) {
                    api.prevent_close();
                    let _ = window.emit(
                        "close-blocked",
                        "Patching is in progress! Do NOT close PatchForge or open Steam until it finishes.",
                    );
                } else if updater::is_updating() {
                    updater::cancel_active_update();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_steam_status,
            get_saved_steam_account,
            sign_out_steam,
            get_settings,
            save_settings,
            get_system_info,
            pick_folder,
            open_folder,
            open_external_url,
            clear_patch_cache,
            list_installed_games,
            run_benchmark,
            start_steam_qr_login,
            cancel_steam_qr_login,
            fetch_update_dry_run,
            execute_live_patch,
            clear_steam_update_queue,
            export_diagnostic_report,
            install_app_update,
            cancel_app_update,
            take_last_update_error
        ])
        .run(tauri::generate_context!())
        .expect("error while running PatchForge");
}

#[cfg(test)]
mod tests {
    use super::{
        build_dry_run_report, clear_patch_cache_in_dir, safe_join_relative,
        sanitize_diagnostic_text, validate_release_url,
    };
    use crate::engine::manifest::{
        ChunkEntry, DepotDiffInput, DepotManifestDto, FileChangeKind, FileManifestEntry,
    };
    use std::collections::HashMap;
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
    fn safe_join_relative_blocks_traversal_and_drive_prefixes() {
        let root = Path::new(r"C:\Games\ARK");
        assert!(safe_join_relative(root, "ShooterGame/Content/Paks/pak0.ucas").is_ok());
        assert!(safe_join_relative(root, "../Steam/steam.exe").is_err());
        assert!(safe_join_relative(root, r"ShooterGame\..\..\Windows\win.ini").is_err());
        assert!(safe_join_relative(root, "/etc/passwd").is_err());
        assert!(safe_join_relative(root, r"C:\Windows\System32\cmd.exe").is_err());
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
    fn disabled_absent_dlc_skipped_and_missing_file_repairs_via_download() {
        let dir = tempdir().unwrap();
        let install_root = dir.path().join("ARK");
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(install_root.join("ShooterGame/Content/Paks")).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();

        let make_file = |name: &str| FileManifestEntry {
            filename: name.to_string(),
            total_size: 1000,
            flags: 0,
            sha1: "aa".repeat(20),
            chunks: vec![ChunkEntry {
                sha1: "bb".repeat(20),
                offset: 0,
                uncompressed_len: 1000,
                compressed_len: 400,
            }],
        };
        let make_new_file = |name: &str| FileManifestEntry {
            filename: name.to_string(),
            total_size: 2000,
            flags: 0,
            sha1: "cc".repeat(20),
            chunks: vec![
                ChunkEntry {
                    sha1: "bb".repeat(20),
                    offset: 1000,
                    uncompressed_len: 1000,
                    compressed_len: 400,
                },
                ChunkEntry {
                    sha1: "dd".repeat(20),
                    offset: 0,
                    uncompressed_len: 1000,
                    compressed_len: 500,
                },
            ],
        };

        // Depot 3349320 is disabled in DisabledDLC and missing on disk -> skipped cleanly
        // Depot 2399831 has pakchunk6-Windows.ucas missing on disk -> falls back to full CDN repair
        let diffs = vec![
            DepotDiffInput {
                depot_id: 3349320,
                key_app_id: Some(3349320),
                old_manifest_missing: false,
                old_manifest: Some(DepotManifestDto {
                    depot_id: 3349320,
                    manifest_id: "1".into(),
                    files: vec![make_file("ShooterGame/Content/Paks/pakchunk5-Windows.ucas")],
                }),
                new_manifest: DepotManifestDto {
                    depot_id: 3349320,
                    manifest_id: "2".into(),
                    files: vec![make_new_file("ShooterGame/Content/Paks/pakchunk5-Windows.ucas")],
                },
            },
            DepotDiffInput {
                depot_id: 2399831,
                key_app_id: Some(2399830),
                old_manifest_missing: false,
                old_manifest: Some(DepotManifestDto {
                    depot_id: 2399831,
                    manifest_id: "10".into(),
                    files: vec![make_file("ShooterGame/Content/Paks/pakchunk6-Windows.ucas")],
                }),
                new_manifest: DepotManifestDto {
                    depot_id: 2399831,
                    manifest_id: "11".into(),
                    files: vec![make_new_file("ShooterGame/Content/Paks/pakchunk6-Windows.ucas")],
                },
            },
        ];

        let mut depot_dlc_map = HashMap::new();
        depot_dlc_map.insert(3349320u32, 3349320u32);

        let report = build_dry_run_report(
            2399830,
            "100".into(),
            "101".into(),
            &diffs,
            2048,
            &install_root,
            &cache_dir,
            &[3349320],
            &depot_dlc_map,
        )
        .unwrap();

        assert_eq!(report.files.len(), 1);
        assert_eq!(report.files[0].filename, "ShooterGame/Content/Paks/pakchunk6-Windows.ucas");
        assert_eq!(report.files[0].status, FileChangeKind::Repair);
        assert_eq!(report.files[0].shift_bytes, 0);
        assert_eq!(report.files[0].download_bytes_uncompressed, 2000);
        assert!(report.warnings.iter().any(|w| w.contains("disabled in Steam")));
        assert!(report.warnings.iter().any(|w| w.contains("missing on disk")));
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
}
