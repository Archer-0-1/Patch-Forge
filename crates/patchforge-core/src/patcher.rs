use crate::config::{
    app_data_dir, append_runtime_log, cache_root, clear_patch_cache_in_dir,
    default_token_storage_label, dir_size_bytes, format_utc_now, get_saved_steam_account,
    get_saved_steam_session, load_settings, runtime_log_path, safe_join_relative,
    sanitize_diagnostic_text, work_dir_for, AppSettings,
};
use crate::engine::executor::{
    execute_file_plan_with_updates, select_fast_verify_offsets, verify_file_chunks_with_progress,
    verify_file_precondition, ExecutionConfig, ExecutionUpdate, FilePrecheck,
};
use crate::engine::manifest::{
    DepotDiffInput, FileChangeKind, FileDryRunReport, FileManifestEntry, PatchDryRunReport,
};
use crate::engine::planner::{build_file_plan, FilePatchPlan};
use crate::engine::steam::{
    check_acf_writable, clear_steam_queue_only, discover_installed_games_with_extra,
    find_running_game_processes, find_wal_files_bounded, free_space_for_path, is_steam_running,
    same_volume, set_active_wal_flag, update_appmanifest_acf, InstalledGame, SteamDiscoveryResult,
};
use crate::engine::wal::PatchWal;
use crate::sidecar::{
    cancel_active_sidecar, find_sidecar_exe, run_sidecar_interactive, run_sidecar_streaming,
    sidecar_binary_display_name, sidecar_command,
};
use crate::updater;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use sysinfo::System;

#[cfg(target_os = "linux")]
use std::process::Child;

static IS_PATCHING: AtomicBool = AtomicBool::new(false);

pub fn is_patching() -> bool {
    IS_PATCHING.load(Ordering::SeqCst)
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetThreadExecutionState(es_flags: u32) -> u32;
}

/// Prevents system sleep while patching is active (Windows SetThreadExecutionState / Linux systemd-inhibit).
pub struct PatchSessionGuard {
    #[cfg(target_os = "linux")]
    inhibit_child: Option<Child>,
}

impl PatchSessionGuard {
    pub fn try_acquire() -> Result<Self, String> {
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
        #[cfg(target_os = "linux")]
        let inhibit_child = std::process::Command::new("systemd-inhibit")
            .args([
                "--what=sleep:idle",
                "--who=PatchForge",
                "--why=In-place Steam game patch in progress",
                "--mode=block",
                "cat",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();

        Ok(Self {
            #[cfg(target_os = "linux")]
            inhibit_child,
        })
    }
}

impl Drop for PatchSessionGuard {
    fn drop(&mut self) {
        IS_PATCHING.store(false, Ordering::SeqCst);
        #[cfg(windows)]
        unsafe {
            SetThreadExecutionState(0x8000_0000);
        }
        #[cfg(target_os = "linux")]
        if let Some(mut child) = self.inhibit_child.take() {
            drop(child.stdin.take());
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemInfo {
    pub app_version: String,
    pub os: String,
    pub token_storage: String,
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
pub struct DiagnosticExportResult {
    pub path: String,
    pub preview: String,
}

#[derive(Debug, Clone)]
pub enum LoginEvent {
    Status(String),
    QrUrl(String),
    AuthCodeRequired {
        kind: String,
        email: Option<String>,
        previous_incorrect: bool,
    },
    Success {
        account_name: String,
    },
}

#[derive(Debug, Clone)]
pub enum DryRunEvent {
    Status(String),
}

#[derive(Debug, Clone)]
pub enum PatchEvent {
    Status(String),
    DownloadProgress {
        done: u64,
        total: u64,
        depot_done: u64,
        depot_total: u64,
        speed_mb_s: f64,
    },
    ShiftProgress {
        file: String,
        done: u64,
        total: u64,
        file_index: usize,
        file_count: usize,
        overall_done: u64,
        overall_total: u64,
        speed_mb_s: f64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlanBundle {
    app_id: u32,
    new_build_id: String,
    diffs: Vec<DepotDiffInput>,
}

pub fn get_system_info_core(sidecar_override: Option<&Path>) -> SystemInfo {
    let settings = load_settings();
    let mut sys = System::new();
    sys.refresh_memory();
    let total_ram_mb = (sys.total_memory() / (1024 * 1024)).max(2048);
    let logical_cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let sidecar = find_sidecar_exe(sidecar_override);
    let cache = cache_root(&settings);
    let cache_free_bytes = free_space_for_path(&cache);
    let cache_used_bytes = dir_size_bytes(&cache);
    let token_storage = get_saved_steam_session()
        .map(|s| s.storage)
        .unwrap_or_else(|| default_token_storage_label().to_string());

    SystemInfo {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        token_storage,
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

pub fn list_installed_games_core(extra_libraries: &[PathBuf]) -> SteamDiscoveryResult {
    discover_installed_games_with_extra(extra_libraries)
}

pub fn clear_patch_cache_core(settings: &AppSettings) -> Result<u64, String> {
    if is_patching() {
        return Err("Cannot clear patch cache while patching is active.".into());
    }
    let cache = cache_root(settings);
    clear_patch_cache_in_dir(&cache)
}

pub fn find_game_by_query<'a>(
    games: &'a [InstalledGame],
    query: &str,
) -> Result<&'a InstalledGame, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Game query cannot be empty.".to_string());
    }

    if let Ok(app_id) = q.parse::<u32>() {
        if let Some(g) = games.iter().find(|g| g.app_id == app_id) {
            return Ok(g);
        }
        return Err(format!("No installed Steam game found with AppID {}.", app_id));
    }

    let ql = q.to_ascii_lowercase();
    if let Some(g) = games.iter().find(|g| g.name.to_ascii_lowercase() == ql) {
        return Ok(g);
    }

    let matches: Vec<&InstalledGame> = games
        .iter()
        .filter(|g| g.name.to_ascii_lowercase().contains(&ql) || g.install_dir.to_ascii_lowercase().contains(&ql))
        .collect();

    match matches.len() {
        0 => Err(format!("No installed Steam game matching '{}'.", q)),
        1 => Ok(matches[0]),
        _ => {
            let names: Vec<String> = matches
                .iter()
                .map(|g| format!("{} ({})", g.name, g.app_id))
                .collect();
            Err(format!(
                "Multiple games match '{}': {}. Specify the AppID instead.",
                q,
                names.join(", ")
            ))
        }
    }
}

pub fn start_steam_qr_login_core<F>(
    sidecar_override: Option<&Path>,
    mut on_event: F,
) -> Result<serde_json::Value, String>
where
    F: FnMut(LoginEvent),
{
    let _ = cancel_active_sidecar();
    let sidecar = find_sidecar_exe(sidecar_override).ok_or_else(|| {
        format!(
            "{} not found next to PatchForge. Reinstall or build steam-sidecar (or pass --sidecar).",
            sidecar_binary_display_name()
        )
    })?;

    let child = sidecar_command(&sidecar)
        .arg("login-qr")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn SteamSidecar: {}", e))?;

    let payload = run_sidecar_streaming(child, "login_success", true, |ev| {
        match ev.event_type.as_str() {
            "login_status" => {
                if let Some(s) = ev.payload.as_str() {
                    on_event(LoginEvent::Status(s.to_string()));
                }
            }
            "qr_url" => {
                if let Some(url) = ev.payload.get("url").and_then(|v| v.as_str()) {
                    on_event(LoginEvent::QrUrl(url.to_string()));
                }
            }
            "login_success" => {
                if let Some(acc) = ev.payload.get("accountName").and_then(|v| v.as_str()) {
                    on_event(LoginEvent::Success {
                        account_name: acc.to_string(),
                    });
                }
            }
            _ => {}
        }
    })?;

    Ok(payload.unwrap_or_else(|| serde_json::json!({ "ok": false })))
}

pub fn start_steam_credentials_login_core<F, P>(
    sidecar_override: Option<&Path>,
    username: &str,
    password: &str,
    mut on_event: F,
    mut on_code_prompt: P,
) -> Result<serde_json::Value, String>
where
    F: FnMut(LoginEvent),
    P: FnMut(&str, Option<&str>, bool) -> Result<String, String>,
{
    use std::io::Write;

    let _ = cancel_active_sidecar();
    let sidecar = find_sidecar_exe(sidecar_override).ok_or_else(|| {
        format!(
            "{} not found next to PatchForge. Reinstall or build steam-sidecar (or pass --sidecar).",
            sidecar_binary_display_name()
        )
    })?;

    let mut child = sidecar_command(&sidecar)
        .arg("login-credentials")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn SteamSidecar: {}", e))?;

    // Send credentials strictly over stdin JSON (never argv/env)
    let creds = serde_json::json!({
        "username": username,
        "password": password,
    });
    if let Some(ref mut si) = child.stdin {
        writeln!(si, "{}", creds)
            .and_then(|_| si.flush())
            .map_err(|e| format!("Failed sending credentials to sidecar: {}", e))?;
    }

    let payload = run_sidecar_interactive(child, "login_success", true, |ev, _has_stdin| {
        match ev.event_type.as_str() {
            "login_status" => {
                if let Some(s) = ev.payload.as_str() {
                    on_event(LoginEvent::Status(s.to_string()));
                }
                Ok(None)
            }
            "auth_code_required" => {
                let kind = ev
                    .payload
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("device")
                    .to_string();
                let email = ev
                    .payload
                    .get("email")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let prev_bad = ev
                    .payload
                    .get("previousIncorrect")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                on_event(LoginEvent::AuthCodeRequired {
                    kind: kind.clone(),
                    email: email.clone(),
                    previous_incorrect: prev_bad,
                });
                let code = on_code_prompt(&kind, email.as_deref(), prev_bad)?;
                Ok(Some(serde_json::json!({ "code": code.trim() }).to_string()))
            }
            "login_success" => {
                if let Some(acc) = ev.payload.get("accountName").and_then(|v| v.as_str()) {
                    on_event(LoginEvent::Success {
                        account_name: acc.to_string(),
                    });
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    })?;

    Ok(payload.unwrap_or_else(|| serde_json::json!({ "ok": false })))
}

pub fn fetch_update_dry_run_core<F>(
    game: &InstalledGame,
    ram_budget_mb: u64,
    settings: &AppSettings,
    sidecar_override: Option<&Path>,
    mut on_event: F,
) -> Result<PatchDryRunReport, String>
where
    F: FnMut(DryRunEvent),
{
    let sidecar = find_sidecar_exe(sidecar_override).ok_or_else(|| {
        format!(
            "{} not found next to PatchForge. Reinstall or build steam-sidecar (or pass --sidecar).",
            sidecar_binary_display_name()
        )
    })?;

    let work_dir = work_dir_for(game.app_id, settings);
    let plan_json_path = work_dir.join("plan_bundle.json");
    let _ = std::fs::remove_file(&plan_json_path);

    let depots_arg = serde_json::to_string(&game.installed_depots).map_err(|e| e.to_string())?;
    let branch = if game.branch.trim().is_empty() {
        "public".to_string()
    } else {
        game.branch.clone()
    };

    on_event(DryRunEvent::Status(
        "Connecting to Steam & fetching depot manifests...".to_string(),
    ));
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
            if let Some(s) = ev.payload.as_str() {
                on_event(DryRunEvent::Status(s.to_string()));
            }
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
    let repair_count = report
        .files
        .iter()
        .filter(|f| f.status == FileChangeKind::Repair)
        .count();
    if game.has_steam_staged_update && repair_count > 0 {
        report.warnings.insert(
            0,
            format!(
                "Steam has a paused/in-progress staged update (StateFlags={}) and {} game file(s) are missing from the install folder (likely moved into steamapps/downloading/{}). Run Steam 'Verify integrity of game files' first to restore them, then exit Steam completely before using PatchForge.",
                game.state_flags, repair_count, game.app_id
            ),
        );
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

/// Validates lexically that a relative symlink target from `link_path` resolves inside `install_root`.
pub fn validate_symlink_target(
    install_root: &Path,
    link_path: &Path,
    raw_target: &str,
) -> Result<(), String> {
    if raw_target.is_empty() || raw_target.contains('\0') {
        return Err("Empty or invalid symlink target.".to_string());
    }
    let norm_target = raw_target.replace('\\', "/");
    if norm_target.starts_with('/') {
        return Err(format!("Absolute symlink target blocked: {}", raw_target));
    }
    let bytes = norm_target.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("Drive-prefixed symlink target blocked: {}", raw_target));
    }

    let parent = link_path
        .parent()
        .ok_or_else(|| "Symlink has no parent directory.".to_string())?;
    let rel_parent = parent
        .strip_prefix(install_root)
        .map_err(|_| "Symlink path escapes install root.".to_string())?;

    let mut depth_stack: Vec<String> = Vec::new();
    for comp in rel_parent.components() {
        if let Component::Normal(seg) = comp {
            depth_stack.push(seg.to_string_lossy().to_string());
        }
    }
    for comp in Path::new(&norm_target).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => depth_stack.push(seg.to_string_lossy().to_string()),
            Component::ParentDir => {
                if depth_stack.pop().is_none() {
                    return Err(format!(
                        "Symlink target escapes install root: {}",
                        raw_target
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Unsafe symlink target: {}", raw_target));
            }
        }
    }
    Ok(())
}

pub fn build_dry_run_report(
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
            if new_f.is_directory() || new_f.is_symlink() {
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

pub fn ensure_no_blocking_processes(install_root: &Path, game_name: &str) -> Result<(), String> {
    if is_steam_running() {
        return Err("Steam is currently running. Exit Steam completely before patching.".into());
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

#[cfg(unix)]
fn apply_executable_bit(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        let mode = perms.mode();
        if (mode & 0o111) == 0 {
            let next_mode = if (mode & 0o777) == 0 {
                0o755
            } else {
                mode | 0o111
            };
            perms.set_mode(next_mode);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
}

pub fn execute_live_patch_core<F>(
    game: &InstalledGame,
    ram_budget_mb: u64,
    full_verify: bool,
    fast_mode: bool,
    settings: &AppSettings,
    sidecar_override: Option<&Path>,
    mut on_event: F,
) -> Result<String, String>
where
    F: FnMut(PatchEvent),
{
    let install_root = PathBuf::from(&game.full_install_path);
    ensure_no_blocking_processes(&install_root, &game.name)?;
    check_acf_writable(Path::new(&game.acf_path)).map_err(|e| e.to_string())?;

    let sidecar = find_sidecar_exe(sidecar_override).ok_or_else(|| {
        format!(
            "{} not found next to PatchForge. Reinstall or build steam-sidecar (or pass --sidecar).",
            sidecar_binary_display_name()
        )
    })?;

    let _guard = PatchSessionGuard::try_acquire()?;

    let work_dir = work_dir_for(game.app_id, settings);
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

    let io_window_mb = settings
        .io_window_mb
        .map(|mb| mb.clamp(8, 256))
        .unwrap_or(if fast_mode { 128 } else { 32 });
    let config = ExecutionConfig {
        io_window_bytes: (io_window_mb as usize) * 1024 * 1024,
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
    let mut symlinks_to_create: Vec<(PathBuf, String)> = Vec::new();
    let mut files_to_delete: Vec<(PathBuf, u64)> = Vec::new();
    let mut updated_depots: HashMap<u32, (String, u64)> = HashMap::new();
    for (k, v) in &game.installed_depots {
        updated_depots.insert(*k, (v.clone(), 0));
    }
    let mut size_delta: i128 = 0;
    let mut already_up_to_date_count = 0usize;

    on_event(PatchEvent::Status(
        "Checking game files before downloading...".to_string(),
    ));

    let total_manifest_files: usize = sorted_diffs
        .iter()
        .map(|d| {
            d.new_manifest
                .files
                .iter()
                .filter(|f| !f.is_directory() && !f.is_symlink())
                .count()
        })
        .sum();
    let mut checked_manifest_files = 0usize;
    let mut last_check_emit = Instant::now() - Duration::from_secs(1);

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
                if let Some(ref target) = new_f.link_target {
                    let link_path = safe_join_relative(&install_root, &new_f.filename)?;
                    if validate_symlink_target(&install_root, &link_path, target).is_ok() {
                        symlinks_to_create.push((link_path, target.clone()));
                    } else {
                        append_runtime_log(
                            "WARN",
                            &format!(
                                "Skipped unsafe symlink {} -> {}",
                                new_f.filename, target
                            ),
                        );
                    }
                }
                continue;
            }
            let target_path = safe_join_relative(&install_root, &new_f.filename)?;
            checked_manifest_files += 1;
            if last_check_emit.elapsed() >= Duration::from_millis(150) {
                last_check_emit = Instant::now();
                on_event(PatchEvent::Status(format!(
                    "Checking game files ({}/{}): {}",
                    checked_manifest_files, total_manifest_files, new_f.filename
                )));
            }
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
                #[cfg(unix)]
                if new_f.is_executable() && target_path.exists() {
                    apply_executable_bit(&target_path);
                }
                continue;
            }

            let needs_existing_file = !plan.ops.is_empty() || plan.report.unchanged_bytes > 0;
            match verify_file_precondition(
                &target_path,
                effective_old_f,
                new_f,
                needs_existing_file,
            )
            .map_err(|e| e.to_string())?
            {
                FilePrecheck::AlreadyUpToDate => {
                    #[cfg(unix)]
                    if new_f.is_executable() {
                        apply_executable_bit(&target_path);
                    }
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
                if p.exists() || p.symlink_metadata().is_ok() {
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
    let wal_overhead = if fast_mode {
        0
    } else {
        config.io_window_bytes as u64
    };
    let target_needed = wal_overhead
        .saturating_add(max_disk_spill)
        .saturating_add(growth);
    let headroom = 64 * 1024 * 1024u64;

    if same_volume(&install_root, &work_dir) {
        let combined_needed = total_dl_uncompressed
            .saturating_add(target_needed)
            .saturating_add(headroom);
        if target_drive_free_bytes > 0 && target_drive_free_bytes < combined_needed {
            let msg = format!(
                "Not enough free space on shared game + cache drive ({:.2} GB free, {:.2} GB required for diff chunks + WAL + growth).",
                target_drive_free_bytes as f64 / 1_073_741_824.0,
                combined_needed as f64 / 1_073_741_824.0
            );
            append_runtime_log("ERROR", &format!("Precheck aborted: {}", msg));
            return Err(msg);
        }
    } else {
        if cache_drive_free_bytes > 0 && cache_drive_free_bytes < total_dl_uncompressed {
            let msg = format!(
                "Not enough free space in chunk cache ({}) — {:.2} GB free, {:.2} GB required.",
                work_dir.display(),
                cache_drive_free_bytes as f64 / 1_073_741_824.0,
                total_dl_uncompressed as f64 / 1_073_741_824.0
            );
            append_runtime_log("ERROR", &format!("Precheck aborted: {}", msg));
            return Err(msg);
        }
        let target_req = target_needed.saturating_add(headroom);
        if target_drive_free_bytes > 0 && target_drive_free_bytes < target_req {
            let msg = format!(
                "Not enough free space on game drive ({}) — {:.2} GB free, {:.2} GB required.",
                install_root.display(),
                target_drive_free_bytes as f64 / 1_073_741_824.0,
                target_req as f64 / 1_073_741_824.0
            );
            append_runtime_log("ERROR", &format!("Precheck aborted: {}", msg));
            return Err(msg);
        }
    }

    let cdn_threads_num = settings
        .cdn_threads
        .map(|t| t.clamp(4, 64))
        .unwrap_or(if fast_mode { 32 } else { 16 });
    let cdn_threads = cdn_threads_num.to_string();
    append_runtime_log(
        "INFO",
        &format!(
            "Patch start app={} files={} skipped_uptodate={} fast={} io_mb={} cdn_threads={} dl={}B",
            game.app_id,
            file_tasks.len(),
            already_up_to_date_count,
            fast_mode,
            io_window_mb,
            cdn_threads_num,
            total_dl_uncompressed
        ),
    );

    // Phase 1: Download only the changed chunks per depot
    on_event(PatchEvent::Status(format!(
        "Downloading diff chunks ({} CDN threads)...",
        cdn_threads
    )));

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
                .arg(&cdn_threads)
                .arg(key_app_id.to_string())
                .arg(&branch)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("Failed spawning chunk downloader: {}", e))?;

            let dl_started = Instant::now();
            let mut last_dl_emit = Instant::now() - Duration::from_secs(1);
            run_sidecar_streaming(child, "download_complete", false, |ev| {
                if ev.event_type == "download_progress" {
                    let done = ev.payload.get("done").and_then(|v| v.as_u64()).unwrap_or(0);
                    let depot_total = ev
                        .payload
                        .get("total")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(depot_dl_bytes);
                    let is_final = done >= depot_total;
                    if !is_final && last_dl_emit.elapsed() < Duration::from_millis(100) {
                        return;
                    }
                    last_dl_emit = Instant::now();
                    let elapsed_s = dl_started.elapsed().as_secs_f64().max(0.05);
                    let speed_mb_s = (done as f64 / (1024.0 * 1024.0)) / elapsed_s;
                    let overall_done = completed_dl_before_depot.saturating_add(done);
                    let overall_total = total_dl_bytes.max(overall_done);
                    on_event(PatchEvent::DownloadProgress {
                        done: overall_done,
                        total: overall_total,
                        depot_done: done,
                        depot_total,
                        speed_mb_s,
                    });
                }
            })
            .map_err(|e| {
                append_runtime_log("ERROR", &format!("Download depot {} failed: {}", depot_id, e));
                e
            })?;
            completed_dl_before_depot = completed_dl_before_depot.saturating_add(depot_dl_bytes);
        }
    }

    ensure_no_blocking_processes(&install_root, &game.name)?;

    for dir_path in dirs_to_create {
        let _ = std::fs::create_dir_all(dir_path);
    }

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
        let mode_tag = if fast_mode {
            format!("TURBO {}MB", io_window_mb)
        } else {
            format!("WAL Safe {}MB", io_window_mb)
        };
        on_event(PatchEvent::Status(format!(
            "Shifting in-place ({}, {}/{}): {}",
            mode_tag,
            file_idx + 1,
            total_files,
            fname
        )));

        let base_overall = overall_shift_done;
        let mut last_shift_emit = Instant::now() - Duration::from_secs(1);
        let mut last_status_stage = String::new();
        execute_file_plan_with_updates(
            target_path,
            plan,
            &new_f.sha1,
            &config,
            |chunk| {
                let p = chunk_cache.join(format!("{}.chunk", chunk.sha1.to_ascii_lowercase()));
                std::fs::read(&p)
                    .map_err(|e| anyhow::anyhow!("Missing downloaded chunk {:?}: {}", p, e))
            },
            |update| match update {
                ExecutionUpdate::Progress { done, total } => {
                    let is_final = done >= total;
                    if !is_final && last_shift_emit.elapsed() < Duration::from_millis(100) {
                        return;
                    }
                    last_shift_emit = Instant::now();
                    let current_overall = base_overall.saturating_add(done);
                    let elapsed_s = shift_started.elapsed().as_secs_f64().max(0.05);
                    let speed_mb_s = (current_overall as f64 / (1024.0 * 1024.0)) / elapsed_s;
                    on_event(PatchEvent::ShiftProgress {
                        file: fname.clone(),
                        done,
                        total,
                        file_index: file_idx + 1,
                        file_count: total_files,
                        overall_done: current_overall,
                        overall_total: overall_shift_total,
                        speed_mb_s,
                    });
                }
                ExecutionUpdate::Status(stage) => {
                    if stage != last_status_stage {
                        last_status_stage = stage.to_string();
                        on_event(PatchEvent::Status(format!(
                            "{} ({}/{}): {}",
                            stage,
                            file_idx + 1,
                            total_files,
                            fname
                        )));
                    }
                }
            },
        )
        .map_err(|e| {
            append_runtime_log("ERROR", &format!("Shift failed {}: {}", new_f.filename, e));
            e.to_string()
        })?;

        #[cfg(unix)]
        if new_f.is_executable() {
            apply_executable_bit(target_path);
        }

        overall_shift_done = overall_shift_done.saturating_add(file_work);

        if !fast_mode || full_verify {
            on_event(PatchEvent::Status(format!(
                "Verifying SHA-1 ({}/{}): {}",
                file_idx + 1,
                total_files,
                new_f.filename
            )));
            let verify_offsets: Option<Vec<u64>> = if full_verify {
                None
            } else {
                select_fast_verify_offsets(plan, new_f)
            };
            let (tx, rx) = std::sync::mpsc::sync_channel::<(u64, u64)>(4);
            let bad = std::thread::scope(|s| {
                let handle = s.spawn(move || {
                    let res = verify_file_chunks_with_progress(
                        target_path,
                        new_f,
                        verify_offsets.as_deref(),
                        |done, total| {
                            let _ = tx.try_send((done, total));
                        },
                    );
                    drop(tx);
                    res
                });
                while let Ok((done, total)) = rx.recv() {
                    let pct = ((done as f64 / total.max(1) as f64) * 100.0).min(100.0);
                    on_event(PatchEvent::Status(format!(
                        "Verifying SHA-1 ({}/{} · {:.0}%): {}",
                        file_idx + 1,
                        total_files,
                        pct,
                        new_f.filename
                    )));
                }
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("Verification worker panicked"))?
            })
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

    // Create/refresh validated symlinks on Unix for native Linux games
    #[cfg(unix)]
    for (link_path, target) in &symlinks_to_create {
        if let Some(parent) = link_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if link_path.symlink_metadata().is_ok() {
            let _ = std::fs::remove_file(link_path);
        }
        if let Err(e) = std::os::unix::fs::symlink(target, link_path) {
            append_runtime_log(
                "WARN",
                &format!("Failed creating symlink {} -> {}: {}", link_path.display(), target, e),
            );
        }
    }
    #[cfg(not(unix))]
    let _ = symlinks_to_create;

    // Delete removed files from old manifest
    for (del_path, _) in &files_to_delete {
        let _ = std::fs::remove_file(del_path);
    }

    set_active_wal_flag(&install_root, false);

    // Phase 4: Sync Steam's appmanifest_*.acf and clear residuals
    on_event(PatchEvent::Status(
        "Syncing Steam manifest & clearing queue...".to_string(),
    ));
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
}

pub fn clear_steam_update_queue_core(game: &InstalledGame) -> Result<String, String> {
    let removed = clear_steam_queue_only(Path::new(&game.acf_path)).map_err(|e| e.to_string())?;
    Ok(format!(
        "Cleared Steam update queue for {} (removed {} residual staging item(s)). You can reopen Steam now.",
        game.name, removed
    ))
}

pub fn build_diagnostic_report_text(
    game: Option<&InstalledGame>,
    activity_log: &[String],
    last_error: Option<&str>,
    sidecar_override: Option<&Path>,
) -> String {
    let settings = load_settings();
    let sys_info = get_system_info_core(sidecar_override);
    let extra: Vec<PathBuf> = settings.custom_libraries.iter().map(PathBuf::from).collect();
    let discovery = list_installed_games_core(&extra);
    let saved_account = get_saved_steam_account();
    let (utc_ts, _) = format_utc_now();

    let mut lines: Vec<String> = Vec::new();
    lines.push("======================================================================".into());
    lines.push(format!(
        "PatchForge for Steam v{} Diagnostic Report (Generated {})",
        sys_info.app_version, utc_ts
    ));
    lines.push(
        "NOTE: Steam login tokens, passwords, SteamID64 LastOwner, and local usernames are redacted."
            .into(),
    );
    lines.push("======================================================================".into());
    lines.push(String::new());

    lines.push("[System]".into());
    lines.push(format!(
        "OS / Arch        : {} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    lines.push(format!(
        "Install / Auth   : {} / {}",
        sys_info.install_kind, sys_info.token_storage
    ));
    lines.push(format!(
        "RAM / Threads    : {} MB / {}",
        sys_info.total_ram_mb, sys_info.logical_cpus
    ));
    lines.push(format!(
        "RAM Pool Setting : {} MB (fast_mode={}, full_verify={})",
        settings.ram_budget_mb, settings.fast_mode, settings.full_verify
    ));
    lines.push(format!(
        "Sidecar Ready    : {} ({})",
        sys_info.sidecar_found,
        sys_info.sidecar_path.as_deref().unwrap_or("none")
    ));
    lines.push(format!(
        "Cache Directory  : {} ({:.2} GB free, {:.2} MB used)",
        sys_info.cache_dir,
        sys_info.cache_free_bytes as f64 / 1_073_741_824.0,
        sys_info.cache_used_bytes as f64 / 1_048_576.0
    ));
    lines.push(format!("Steam Running    : {}", is_steam_running()));
    lines.push(format!(
        "Steam Session    : {}",
        if saved_account.is_some() {
            "present"
        } else {
            "none"
        }
    ));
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
        lines.push(format!(
            "Build / State    : {} / StateFlags={} / Branch={}",
            g.build_id, g.state_flags, g.branch
        ));
        lines.push(format!("Pending WAL Flag : {}", g.has_pending_wal));
        lines.push(format!("Steam Staged     : {}", g.has_steam_staged_update));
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
                        lines.push(format!(
                            "    ... and {} more anomalous file(s)",
                            anomaly_count - 40
                        ));
                    }
                }
                lines.push(String::new());
            }
        }
    }

    if !activity_log.is_empty() {
        lines.push(format!(
            "[UI Activity Log ({} entries)]",
            activity_log.len().min(200)
        ));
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

pub fn export_diagnostic_report_core(
    game: Option<&InstalledGame>,
    activity_log: &[String],
    last_error: Option<&str>,
    sidecar_override: Option<&Path>,
    reveal_in_file_manager: bool,
) -> Result<DiagnosticExportResult, String> {
    let (_, ts_compact) = format_utc_now();
    let diag_dir = app_data_dir().join("diagnostics");
    std::fs::create_dir_all(&diag_dir).map_err(|e| e.to_string())?;
    let out_path = diag_dir.join(format!("PatchForge-Diagnostics-{}.txt", ts_compact));
    let report = build_diagnostic_report_text(game, activity_log, last_error, sidecar_override);
    std::fs::write(&out_path, &report).map_err(|e| e.to_string())?;

    if reveal_in_file_manager {
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("explorer")
                .arg(format!("/select,{}", out_path.display()))
                .spawn();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let _ = std::process::Command::new("xdg-open").arg(&diag_dir).spawn();
        }
    }

    let preview: String = report.lines().take(25).collect::<Vec<_>>().join("\n");
    Ok(DiagnosticExportResult {
        path: out_path.to_string_lossy().to_string(),
        preview,
    })
}

#[cfg(test)]
mod tests {
    use super::{build_dry_run_report, validate_symlink_target};
    use crate::engine::manifest::{
        ChunkEntry, DepotDiffInput, DepotManifestDto, FileChangeKind, FileManifestEntry,
    };
    use std::collections::HashMap;
    use std::path::Path;
    use tempfile::tempdir;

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
            link_target: None,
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
            link_target: None,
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
        assert_eq!(
            report.files[0].filename,
            "ShooterGame/Content/Paks/pakchunk6-Windows.ucas"
        );
        assert_eq!(report.files[0].status, FileChangeKind::Repair);
        assert_eq!(report.files[0].shift_bytes, 0);
        assert_eq!(report.files[0].download_bytes_uncompressed, 2000);
        assert!(report.warnings.iter().any(|w| w.contains("disabled in Steam")));
        assert!(report.warnings.iter().any(|w| w.contains("missing on disk")));
    }

    #[test]
    fn symlink_target_validation_blocks_escape() {
        let root = Path::new("/games/demo");
        let link = Path::new("/games/demo/lib/libfoo.so");
        assert!(validate_symlink_target(root, link, "libfoo.so.1").is_ok());
        assert!(validate_symlink_target(root, link, "../bin/libfoo.so.1").is_ok());
        assert!(validate_symlink_target(root, link, "../../etc/passwd").is_err());
        assert!(validate_symlink_target(root, link, "/usr/lib/libfoo.so").is_err());
        assert!(validate_symlink_target(root, link, r"C:\Windows\system32\foo.dll").is_err());
    }
}
