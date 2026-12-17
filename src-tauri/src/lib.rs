pub mod engine;

use engine::executor::{
    execute_file_plan, select_fast_verify_offsets, verify_file_chunks_parallel,
    verify_file_precondition, ExecutionConfig, FilePrecheck,
};
use engine::manifest::{
    DepotDiffInput, FileChangeKind, FileDryRunReport, PatchDryRunReport,
};
use engine::planner::build_file_plan;
use engine::steam::{
    check_acf_writable, discover_installed_games_with_extra, find_running_game_processes,
    free_space_for_path, is_steam_running, same_volume, set_active_wal_flag,
    update_appmanifest_acf, InstalledGame, SteamDiscoveryResult,
};
use engine::synthetic_test::{run_synthetic_crash_benchmark, SyntheticTestResult};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;
use sysinfo::System;
use tauri::{AppHandle, Emitter};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static IS_PATCHING: AtomicBool = AtomicBool::new(false);
static ACTIVE_LOGIN_PID: Mutex<Option<u32>> = Mutex::new(None);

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
        return Err(err);
    }

    if !status.success() {
        return Err(format_sidecar_failure(
            "SteamSidecar exited with an error",
            status.code(),
            &stderr_text,
        ));
    }

    if terminal_payload.is_none() {
        return Err(format_sidecar_failure(
            &format!("SteamSidecar exited without '{}' confirmation", expected_terminal_event),
            status.code(),
            &stderr_text,
        ));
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
            game.build_id,
            bundle.new_build_id,
            &bundle.diffs,
            ram_budget_mb,
            install_root,
            &work_dir,
        )?;
        if let Err(e) = check_acf_writable(Path::new(&game.acf_path)) {
            report.warnings.push(e.to_string());
        }
        Ok(report)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn build_dry_run_report(
    app_id: u32,
    old_build_id: String,
    new_build_id: String,
    diffs: &[DepotDiffInput],
    ram_budget_mb: u64,
    install_root: &Path,
    cache_dir: &Path,
) -> Result<PatchDryRunReport, String> {
    let ram_budget = ram_budget_mb * 1024 * 1024;
    let mut file_reports: Vec<FileDryRunReport> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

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

    for diff in diffs {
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
            let old_f = old_map.get(new_f.filename.as_str()).copied();
            let old_sz = old_f.map(|f| f.total_size).unwrap_or(0) as i128;
            let file_delta = (new_f.total_size as i128) - old_sz;

            let plan = build_file_plan(old_f, new_f, ram_budget, 120);
            let r = &plan.report;
            let changed = old_f.is_none()
                || r.download_bytes_uncompressed > 0
                || r.shift_bytes > 0
                || file_delta != 0;

            if changed {
                net_delta += file_delta;
                match r.status {
                    FileChangeKind::Added => added_file_count += 1,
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
                deleted_file_count += 1;
                net_delta -= old_f.total_size as i128;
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

        let branch = if game.branch.trim().is_empty() {
            "public".to_string()
        } else {
            game.branch.clone()
        };

        // Pre-compute dry run checks (disk space & file counts)
        let dry_summary = build_dry_run_report(
            game.app_id,
            game.build_id.clone(),
            bundle.new_build_id.clone(),
            &bundle.diffs,
            ram_budget_mb,
            &install_root,
            &work_dir,
        )?;

        let max_disk_spill = dry_summary
            .files
            .iter()
            .map(|f| f.disk_spill_bytes)
            .max()
            .unwrap_or(0);
        let growth = dry_summary.net_size_delta_bytes.max(0) as u64;
        let wal_overhead = if fast_mode { 0 } else { 32 * 1024 * 1024u64 };
        let target_needed = wal_overhead
            .saturating_add(max_disk_spill)
            .saturating_add(growth);
        let headroom = 64 * 1024 * 1024u64;

        if same_volume(&install_root, &work_dir) {
            let combined_needed = dry_summary
                .total_download_uncompressed
                .saturating_add(target_needed)
                .saturating_add(headroom);
            if dry_summary.target_drive_free_bytes > 0
                && dry_summary.target_drive_free_bytes < combined_needed
            {
                return Err(format!(
                    "Not enough free space on shared game + cache drive ({:.2} GB free, {:.2} GB required for diff chunks + WAL + growth).",
                    dry_summary.target_drive_free_bytes as f64 / 1_073_741_824.0,
                    combined_needed as f64 / 1_073_741_824.0
                ));
            }
        } else {
            if dry_summary.cache_drive_free_bytes > 0
                && dry_summary.cache_drive_free_bytes < dry_summary.total_download_uncompressed
            {
                return Err(format!(
                    "Not enough free space in chunk cache ({}) — {:.2} GB free, {:.2} GB required.",
                    work_dir.display(),
                    dry_summary.cache_drive_free_bytes as f64 / 1_073_741_824.0,
                    dry_summary.total_download_uncompressed as f64 / 1_073_741_824.0
                ));
            }
            let target_req = target_needed.saturating_add(headroom);
            if dry_summary.target_drive_free_bytes > 0
                && dry_summary.target_drive_free_bytes < target_req
            {
                return Err(format!(
                    "Not enough free space on game drive ({}) — {:.2} GB free, {:.2} GB required.",
                    install_root.display(),
                    dry_summary.target_drive_free_bytes as f64 / 1_073_741_824.0,
                    target_req as f64 / 1_073_741_824.0
                ));
            }
        }

        let cdn_threads = if fast_mode { "32" } else { "16" };

        // Phase 1: Download only the changed chunks per depot
        let _ = app.emit(
            "patch-status",
            format!("Downloading diff chunks ({} CDN threads)...", cdn_threads),
        );

        let mut total_dl_bytes = dry_summary.total_download_uncompressed;
        if total_dl_bytes == 0 {
            total_dl_bytes = 1;
        }
        let mut completed_dl_before_depot = 0u64;

        for diff in &bundle.diffs {
            let old_map: HashMap<&str, _> = diff
                .old_manifest
                .as_ref()
                .map(|m| m.files.iter().map(|f| (f.filename.as_str(), f)).collect())
                .unwrap_or_default();

            let mut needed_hashes: HashSet<String> = HashSet::new();
            let mut depot_dl_bytes = 0u64;
            for new_f in &diff.new_manifest.files {
                if new_f.is_directory() || new_f.is_symlink() {
                    continue;
                }
                let old_f = old_map.get(new_f.filename.as_str()).copied();
                let plan = build_file_plan(old_f, new_f, config.ram_budget_bytes, 30);
                for c in plan.downloads {
                    if needed_hashes.insert(c.sha1.to_ascii_lowercase()) {
                        depot_dl_bytes = depot_dl_bytes.saturating_add(c.uncompressed_len);
                    }
                }
            }

            if !needed_hashes.is_empty() {
                let req_list_path = work_dir.join(format!("chunks_{}.json", diff.depot_id));
                let hash_vec: Vec<String> = needed_hashes.into_iter().collect();
                std::fs::write(&req_list_path, serde_json::to_string(&hash_vec).unwrap())
                    .map_err(|e| e.to_string())?;

                let key_app_id = diff.key_app_id.unwrap_or(game.app_id);
                let child = sidecar_command(&sidecar)
                    .arg("download-chunks")
                    .arg(game.app_id.to_string())
                    .arg(diff.depot_id.to_string())
                    .arg(&diff.new_manifest.manifest_id)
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
                })?;
                completed_dl_before_depot = completed_dl_before_depot.saturating_add(depot_dl_bytes);
            }
        }

        // Re-check that user didn't open Steam or the game during download before mutating disk
        ensure_no_blocking_processes(&install_root, &game.name)?;

        // Mark WAL index active while mutating files if WAL is enabled
        if !fast_mode {
            set_active_wal_flag(&install_root, true);
        }

        let mut updated_depots: HashMap<u32, (String, u64)> = HashMap::new();
        for (k, v) in &game.installed_depots {
            updated_depots.insert(*k, (v.clone(), 0));
        }

        // Count actionable files for clean overall progress
        struct PendingFileTask<'a> {
            new_f: &'a engine::manifest::FileManifestEntry,
            old_f: Option<&'a engine::manifest::FileManifestEntry>,
            plan: engine::planner::FilePatchPlan,
        }
        let mut file_tasks: Vec<PendingFileTask> = Vec::new();
        let mut files_to_delete: Vec<(PathBuf, u64)> = Vec::new();
        let mut size_delta: i128 = 0;

        for diff in &bundle.diffs {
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
                    let dir_path = safe_join_relative(&install_root, &new_f.filename)?;
                    let _ = std::fs::create_dir_all(dir_path);
                    continue;
                }
                if new_f.is_symlink() {
                    continue;
                }
                let _ = safe_join_relative(&install_root, &new_f.filename)?;

                let old_f = old_map.get(new_f.filename.as_str()).copied();
                let old_sz = old_f.map(|f| f.total_size).unwrap_or(0) as i128;
                size_delta += (new_f.total_size as i128) - old_sz;

                let plan = build_file_plan(old_f, new_f, config.ram_budget_bytes, 30);
                let needs_work = old_f.is_none()
                    || !plan.ops.is_empty()
                    || !plan.downloads.is_empty()
                    || plan.old_size != plan.new_size;

                if needs_work {
                    file_tasks.push(PendingFileTask { new_f, old_f, plan });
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
            let target_path = safe_join_relative(&install_root, &new_f.filename)?;
            let file_work = plan
                .report
                .shift_bytes
                .saturating_add(plan.report.download_bytes_uncompressed)
                .max(1);

            match verify_file_precondition(
                &target_path,
                task.old_f,
                new_f,
                !plan.ops.is_empty(),
            )
            .map_err(|e| e.to_string())?
            {
                FilePrecheck::AlreadyUpToDate => {
                    overall_shift_done = overall_shift_done.saturating_add(file_work);
                    let _ = app.emit(
                        "patch-status",
                        format!("Already up to date ({}/{}): {}", file_idx + 1, total_files, new_f.filename),
                    );
                    continue;
                }
                FilePrecheck::MismatchedSource(reason) => {
                    return Err(reason);
                }
                FilePrecheck::ReadyToPatch => {}
            }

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
                &target_path,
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
            .map_err(|e| e.to_string())?;

            overall_shift_done = overall_shift_done.saturating_add(file_work);

            if !fast_mode || full_verify {
                let _ = app.emit("patch-status", format!("Verifying SHA-1: {}", new_f.filename));
                let verify_offsets: Option<Vec<u64>> = if full_verify {
                    None
                } else {
                    select_fast_verify_offsets(plan, new_f)
                };
                let bad =
                    verify_file_chunks_parallel(&target_path, new_f, verify_offsets.as_deref())
                        .map_err(|e| e.to_string())?;
                if !bad.is_empty() {
                    return Err(format!(
                        "Verification failed for {}: {} bad chunks (run Steam Verify Integrity).",
                        new_f.filename,
                        bad.len()
                    ));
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

        Ok(format!(
            "Successfully patched {} to build {} in-place{}!",
            game.name,
            bundle.new_build_id,
            if fast_mode { " (Turbo Mode)" } else { "" }
        ))
    })
    .await
    .map_err(|e| e.to_string())?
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if IS_PATCHING.load(Ordering::SeqCst) {
                    api.prevent_close();
                    let _ = window.emit(
                        "close-blocked",
                        "Patching is in progress! Do NOT close PatchForge or open Steam until it finishes.",
                    );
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
            clear_steam_update_queue
        ])
        .run(tauri::generate_context!())
        .expect("error while running PatchForge");
}

#[cfg(test)]
mod tests {
    use super::{clear_patch_cache_in_dir, safe_join_relative, validate_release_url};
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
}
