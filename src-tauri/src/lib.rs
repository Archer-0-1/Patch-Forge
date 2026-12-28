pub use patchforge_core::{config, engine, patcher, sidecar, updater};

use config::{
    get_saved_steam_account as core_get_saved_steam_account, load_settings, open_external_url_in_os,
    open_folder_in_os, save_settings as core_save_settings, AppSettings,
};
use engine::manifest::PatchDryRunReport;
use engine::steam::{is_steam_running, InstalledGame, SteamDiscoveryResult};
use engine::synthetic_test::{run_synthetic_crash_benchmark, SyntheticTestResult};
use patcher::{
    clear_patch_cache_core, clear_steam_update_queue_core, execute_live_patch_core,
    export_diagnostic_report_core, fetch_update_dry_run_core, get_system_info_core, is_patching,
    list_installed_games_core, start_steam_credentials_login_core, start_steam_qr_login_core,
    DiagnosticExportResult, DryRunEvent, LoginEvent, PatchEvent, SystemInfo,
};
use sidecar::{cancel_active_sidecar, sign_out_steam_with_sidecar};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tauri_plugin_dialog::DialogExt;

static PENDING_GUARD_CODE_TX: Mutex<Option<mpsc::Sender<Result<String, String>>>> =
    Mutex::new(None);

fn cancel_pending_guard_code(reason: &str) {
    if let Ok(mut guard) = PENDING_GUARD_CODE_TX.lock() {
        if let Some(tx) = guard.take() {
            let _ = tx.send(Err(reason.to_string()));
        }
    }
}

#[tauri::command]
async fn get_steam_status() -> Result<bool, String> {
    tokio::task::spawn_blocking(is_steam_running)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_saved_steam_account() -> Option<String> {
    core_get_saved_steam_account()
}

#[tauri::command]
async fn sign_out_steam() -> Result<(), String> {
    tokio::task::spawn_blocking(|| sign_out_steam_with_sidecar(None))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn get_settings() -> AppSettings {
    load_settings()
}

#[tauri::command]
fn save_settings(settings: AppSettings) -> Result<AppSettings, String> {
    core_save_settings(settings)
}

#[tauri::command]
async fn get_system_info() -> Result<SystemInfo, String> {
    tokio::task::spawn_blocking(|| get_system_info_core(None))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn pick_folder(app: AppHandle, title: Option<String>) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        let prompt = title.unwrap_or_else(|| "Select Folder".to_string());
        let picked = app.dialog().file().set_title(&prompt).blocking_pick_folder();
        Ok(picked.map(|p| p.to_string()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    open_folder_in_os(Path::new(&path))
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    open_external_url_in_os(&url)
}

#[tauri::command]
async fn clear_patch_cache() -> Result<u64, String> {
    let settings = load_settings();
    tokio::task::spawn_blocking(move || clear_patch_cache_core(&settings))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn list_installed_games() -> Result<SteamDiscoveryResult, String> {
    let settings = load_settings();
    let extra: Vec<PathBuf> = settings.custom_libraries.iter().map(PathBuf::from).collect();
    tokio::task::spawn_blocking(move || list_installed_games_core(&extra))
        .await
        .map_err(|e| e.to_string())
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
    cancel_pending_guard_code("Steam login cancelled.");
    cancel_active_sidecar()
}

#[tauri::command]
async fn start_steam_qr_login(app: AppHandle) -> Result<serde_json::Value, String> {
    cancel_pending_guard_code("Switched to Steam QR login.");
    tokio::task::spawn_blocking(move || {
        start_steam_qr_login_core(None, |ev| match ev {
            LoginEvent::Status(msg) => {
                let _ = app.emit("steam-login-status", msg);
            }
            LoginEvent::QrUrl(url) => {
                let _ = app.emit("steam-qr-url", serde_json::json!({ "url": url }));
            }
            LoginEvent::Success { account_name } => {
                let _ = app.emit(
                    "steam-login-success",
                    serde_json::json!({ "accountName": account_name }),
                );
            }
            LoginEvent::AuthCodeRequired { .. } => {}
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn start_steam_credentials_login(
    app: AppHandle,
    username: String,
    password: String,
) -> Result<serde_json::Value, String> {
    let user = username.trim().to_string();
    if user.is_empty() || password.is_empty() {
        return Err("Steam username and password cannot be empty.".to_string());
    }
    cancel_pending_guard_code("Replaced by a new login attempt.");
    tokio::task::spawn_blocking(move || {
        let res = start_steam_credentials_login_core(
            None,
            &user,
            &password,
            |ev| match ev {
                LoginEvent::Status(msg) => {
                    let _ = app.emit("steam-login-status", msg);
                }
                LoginEvent::AuthCodeRequired {
                    kind,
                    email,
                    previous_incorrect,
                } => {
                    let _ = app.emit(
                        "steam-auth-code-required",
                        serde_json::json!({
                            "kind": kind,
                            "email": email,
                            "previousIncorrect": previous_incorrect,
                        }),
                    );
                }
                LoginEvent::Success { account_name } => {
                    let _ = app.emit(
                        "steam-login-success",
                        serde_json::json!({ "accountName": account_name }),
                    );
                }
                LoginEvent::QrUrl(_) => {}
            },
            |_kind, _email, _prev_bad| {
                let (tx, rx) = mpsc::channel::<Result<String, String>>();
                {
                    let mut guard = PENDING_GUARD_CODE_TX
                        .lock()
                        .map_err(|_| "Internal lock poisoned.".to_string())?;
                    *guard = Some(tx);
                }
                let received = rx
                    .recv()
                    .map_err(|_| "Steam Guard prompt cancelled.".to_string())?;
                if let Ok(mut guard) = PENDING_GUARD_CODE_TX.lock() {
                    *guard = None;
                }
                received
            },
        );
        cancel_pending_guard_code("Steam login ended.");
        res
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn submit_steam_guard_code(code: String) -> Result<(), String> {
    let trimmed = code.trim().to_string();
    if trimmed.is_empty() {
        return Err("Steam Guard code cannot be empty.".to_string());
    }
    let tx = PENDING_GUARD_CODE_TX
        .lock()
        .map_err(|_| "Internal lock poisoned.".to_string())?
        .take()
        .ok_or_else(|| "No active Steam Guard prompt waiting for a code.".to_string())?;
    tx.send(Ok(trimmed))
        .map_err(|_| "Steam login session closed before code was received.".to_string())
}

#[tauri::command]
async fn fetch_update_dry_run(
    app: AppHandle,
    game: InstalledGame,
    ram_budget_mb: u64,
) -> Result<PatchDryRunReport, String> {
    let settings = load_settings();
    tokio::task::spawn_blocking(move || {
        fetch_update_dry_run_core(&game, ram_budget_mb, &settings, None, |ev| match ev {
            DryRunEvent::Status(msg) => {
                let _ = app.emit("dry-run-status", msg);
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn execute_live_patch(
    app: AppHandle,
    game: InstalledGame,
    ram_budget_mb: u64,
    full_verify: bool,
    fast_mode: bool,
) -> Result<String, String> {
    let settings = load_settings();
    tokio::task::spawn_blocking(move || {
        execute_live_patch_core(
            &game,
            ram_budget_mb,
            full_verify,
            fast_mode,
            &settings,
            None,
            |ev| match ev {
                PatchEvent::Status(msg) => {
                    let _ = app.emit("patch-status", msg);
                }
                PatchEvent::DownloadProgress {
                    done,
                    total,
                    depot_done,
                    depot_total,
                    speed_mb_s,
                } => {
                    let _ = app.emit(
                        "patch-download-progress",
                        serde_json::json!({
                            "done": done,
                            "total": total,
                            "depotDone": depot_done,
                            "depotTotal": depot_total,
                            "speedMbS": speed_mb_s,
                        }),
                    );
                }
                PatchEvent::ShiftProgress {
                    file,
                    done,
                    total,
                    file_index,
                    file_count,
                    overall_done,
                    overall_total,
                    speed_mb_s,
                } => {
                    let _ = app.emit(
                        "patch-progress",
                        serde_json::json!({
                            "file": file,
                            "done": done,
                            "total": total,
                            "fileIndex": file_index,
                            "fileCount": file_count,
                            "overallDone": overall_done,
                            "overallTotal": overall_total,
                            "speedMbS": speed_mb_s,
                        }),
                    );
                }
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn export_diagnostic_report(
    game: Option<InstalledGame>,
    activity_log: Vec<String>,
    last_error: Option<String>,
) -> Result<DiagnosticExportResult, String> {
    tokio::task::spawn_blocking(move || {
        export_diagnostic_report_core(
            game.as_ref(),
            &activity_log,
            last_error.as_deref(),
            None,
            true,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn clear_steam_update_queue(game: InstalledGame) -> Result<String, String> {
    tokio::task::spawn_blocking(move || clear_steam_update_queue_core(&game))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_app_update(app: AppHandle) -> Result<updater::UpdateLaunchResult, String> {
    if is_patching() {
        return Err("Cannot update PatchForge while a game patch is in progress.".to_string());
    }
    let _ = cancel_active_sidecar();
    tokio::task::spawn_blocking(move || {
        let exit_handle = app.clone();
        updater::run_self_update(
            true,
            |ev| {
                let _ = app.emit("update-progress", ev);
            },
            move || {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(350));
                    exit_handle.exit(0);
                });
            },
        )
    })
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
        .plugin(tauri_plugin_dialog::init())
        .setup(|_app| {
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(5));
                updater::cleanup_stale_staging_dirs();
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if is_patching() {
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
            start_steam_credentials_login,
            submit_steam_guard_code,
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
