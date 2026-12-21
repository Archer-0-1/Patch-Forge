mod args;
mod path_install;
mod qr;
mod ui;

use args::{Cli, Command, SettingsAction};
use clap::Parser;
use patchforge_core::config::{
    get_saved_steam_account, get_saved_steam_session, load_settings, save_settings,
};
use patchforge_core::engine::manifest::{FileChangeKind, PatchDryRunReport};
use patchforge_core::engine::steam::{is_steam_running, load_game_from_acf_path, InstalledGame};
use patchforge_core::engine::synthetic_test::run_synthetic_crash_benchmark;
use patchforge_core::patcher::{
    clear_patch_cache_core, clear_steam_update_queue_core, execute_live_patch_core,
    export_diagnostic_report_core, fetch_update_dry_run_core, find_game_by_query,
    get_system_info_core, list_installed_games_core, start_steam_credentials_login_core,
    start_steam_qr_login_core, DryRunEvent, LoginEvent, PatchEvent,
};
use patchforge_core::sidecar::sign_out_steam_with_sidecar;
use patchforge_core::updater::{check_latest_release_core, run_self_update};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use ui::{
    confirm_prompt, format_bytes, format_signed_bytes, read_line_prompt, read_password,
    ProgressPrinter, TermStyle,
};

fn main() -> ExitCode {
    let cli = Cli::parse();
    let style = TermStyle::new(cli.no_color);

    match run(cli, &style) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{} {}", style.red("error:"), msg);
            ExitCode::FAILURE
        }
    }
}

fn merge_libraries(settings_libs: &[String], extra_cli: &[PathBuf]) -> Vec<PathBuf> {
    let mut libs: Vec<PathBuf> = settings_libs.iter().map(PathBuf::from).collect();
    libs.extend(extra_cli.iter().cloned());
    libs
}

fn print_dry_run_report(report: &PatchDryRunReport, all_files: bool, style: &TermStyle) {
    println!(
        "{} AppID {}  {} -> {}",
        style.bold("Pre-Flight Dry Run:"),
        report.app_id,
        report.old_build_id,
        style.green(&report.new_build_id)
    );

    for w in &report.warnings {
        println!("  {} {}", style.yellow("warning:"), w);
    }

    if report.files.is_empty() {
        println!(
            "  {}",
            style.green(&format!(
                "Already up to date (build {}).",
                report.new_build_id
            ))
        );
        return;
    }

    let steam_bytes = report.steam_traditional_staging_bytes.max(1);
    let saved_bytes = steam_bytes.saturating_sub(report.patchforge_peak_extra_disk_bytes);
    let saved_pct = ((saved_bytes as f64 / steam_bytes as f64) * 100.0).clamp(0.0, 99.9);

    println!();
    println!(
        "  Diff download     : {} ({} extracted)",
        style.cyan(&format_bytes(report.total_download_compressed)),
        format_bytes(report.total_download_uncompressed)
    );
    println!(
        "  PatchForge peak   : {} (saves {} / {:.1}% vs Steam staging {})",
        style.green(&format_bytes(report.patchforge_peak_extra_disk_bytes)),
        format_bytes(saved_bytes),
        saved_pct,
        format_bytes(report.steam_traditional_staging_bytes)
    );
    println!(
        "  In-place shift    : {} ({} untouched)",
        format_bytes(report.total_shift_bytes),
        format_bytes(report.total_unchanged_bytes)
    );
    println!(
        "  Net size delta    : {}  |  RAM spill peak: {}",
        format_signed_bytes(report.net_size_delta_bytes),
        format_bytes(report.ram_scratch_peak_bytes)
    );
    println!(
        "  Free space        : game drive {}  |  cache drive {}",
        format_bytes(report.target_drive_free_bytes),
        format_bytes(report.cache_drive_free_bytes)
    );
    println!(
        "  Changed files     : {} ({} mod, {} new/repair, {} del)",
        report.files.len(),
        report.modified_file_count,
        report.added_file_count,
        report.deleted_file_count
    );

    let limit = if all_files {
        report.files.len()
    } else {
        report.files.len().min(15)
    };
    println!();
    for f in report.files.iter().take(limit) {
        let tag = match f.status {
            FileChangeKind::Modified => style.cyan("MOD"),
            FileChangeKind::Added => style.green("ADD"),
            FileChangeKind::Deleted => style.red("DEL"),
            FileChangeKind::Truncated => style.yellow("TRM"),
            FileChangeKind::Repair => style.yellow("REP"),
        };
        if f.status == FileChangeKind::Deleted {
            println!(
                "  [{}] {}  ({} removed)",
                tag,
                f.filename,
                format_bytes(f.old_size)
            );
        } else {
            println!(
                "  [{}] {}  ({} -> {} ext, DL {})",
                tag,
                f.filename,
                f.raw_move_chunk_count,
                f.extent_count,
                format_bytes(f.download_bytes_compressed)
            );
        }
    }
    if report.files.len() > limit {
        println!(
            "  {} (pass --all-files to list all)",
            style.dim(&format!(
                "... and {} more file(s)",
                report.files.len() - limit
            ))
        );
    }
}

fn resolve_target_game(
    game_query: &str,
    acf_override: Option<&Path>,
    branch_override: Option<&str>,
    settings_libs: &[String],
    cli_libs: &[PathBuf],
) -> Result<InstalledGame, String> {
    let mut target = if let Some(acf_path) = acf_override {
        load_game_from_acf_path(acf_path).map_err(|e| e.to_string())?
    } else {
        let libs = merge_libraries(settings_libs, cli_libs);
        let discovery = list_installed_games_core(&libs);
        find_game_by_query(&discovery.games, game_query)?.clone()
    };
    if let Some(br) = branch_override.map(str::trim).filter(|s| !s.is_empty()) {
        target.branch = br.to_string();
    }
    Ok(target)
}

fn run(cli: Cli, style: &TermStyle) -> Result<(), String> {
    let sidecar_override: Option<&Path> = cli.sidecar.as_deref();
    let settings = load_settings();

    match cli.command {
        Command::Status { json } => {
            let sys = get_system_info_core(sidecar_override);
            let steam_running = is_steam_running();
            let session = get_saved_steam_session();
            let libs = merge_libraries(&settings.custom_libraries, &[]);
            let discovery = list_installed_games_core(&libs);

            if json {
                let payload = serde_json::json!({
                    "system": sys,
                    "steam_running": steam_running,
                    "steam_account": session.as_ref().map(|s| &s.account_name),
                    "token_storage": sys.token_storage,
                    "steam_root": discovery.steam_root,
                    "libraries": discovery.libraries,
                    "game_count": discovery.games.len(),
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "{} v{} ({}/{})",
                    style.bold("PatchForge CLI"),
                    sys.app_version,
                    sys.os,
                    std::env::consts::ARCH
                );
                println!("  Install kind   : {}", sys.install_kind);
                println!(
                    "  Sidecar        : {}",
                    if sys.sidecar_found {
                        style.green(sys.sidecar_path.as_deref().unwrap_or("found"))
                    } else {
                        style.red("missing (pass --sidecar or set PATCHFORGE_SIDECAR)")
                    }
                );
                println!(
                    "  Steam client   : {}",
                    if steam_running {
                        style.yellow("running (exit Steam before patching)")
                    } else {
                        style.green("closed")
                    }
                );
                println!(
                    "  Steam session  : {}",
                    match session {
                        Some(s) => format!("{} ({})", style.green(&s.account_name), s.storage),
                        None => style.dim("not signed in (run `patchforge-cli login`)"),
                    }
                );
                println!(
                    "  RAM / Threads  : {} MB / {}",
                    sys.total_ram_mb, sys.logical_cpus
                );
                println!(
                    "  Cache dir      : {} ({} free, {} used)",
                    sys.cache_dir,
                    format_bytes(sys.cache_free_bytes),
                    format_bytes(sys.cache_used_bytes)
                );
                println!(
                    "  Steam root     : {}",
                    discovery.steam_root.as_deref().unwrap_or("not found")
                );
                println!(
                    "  Libraries      : {} ({} installed games)",
                    discovery.libraries.len(),
                    discovery.games.len()
                );
                for lib in &discovery.libraries {
                    println!("    - {}", lib);
                }
            }
            Ok(())
        }

        Command::Login {
            credentials,
            username,
            ascii_qr,
        } => {
            if credentials {
                let user = match username {
                    Some(u) if !u.trim().is_empty() => u.trim().to_string(),
                    _ => read_line_prompt("Steam username: ")?,
                };
                if user.trim().is_empty() {
                    return Err("Username cannot be empty.".to_string());
                }
                let password = read_password("Steam password: ")?;
                if password.is_empty() {
                    return Err("Password cannot be empty.".to_string());
                }

                start_steam_credentials_login_core(
                    sidecar_override,
                    &user,
                    &password,
                    |ev| match ev {
                        LoginEvent::Status(msg) => {
                            eprintln!("{}", style.cyan(&msg));
                        }
                        LoginEvent::Success { account_name } => {
                            println!(
                                "{} Signed in to Steam as {}.",
                                style.green("ok:"),
                                style.bold(&account_name)
                            );
                        }
                        _ => {}
                    },
                    |kind, email, prev_bad| {
                        if prev_bad {
                            eprintln!("{}", style.yellow("Previous code was incorrect — try again."));
                        }
                        let prompt = if kind == "email" {
                            format!(
                                "Enter Steam Guard email code ({}): ",
                                email.unwrap_or("check inbox")
                            )
                        } else {
                            "Enter Steam Guard 2FA code: ".to_string()
                        };
                        read_line_prompt(&prompt)
                    },
                )?;
            } else {
                start_steam_qr_login_core(sidecar_override, |ev| match ev {
                    LoginEvent::Status(msg) => {
                        eprintln!("{}", style.cyan(&msg));
                    }
                    LoginEvent::QrUrl(url) => {
                        eprintln!("\n{}", style.bold("Scan with the Steam Mobile app:"));
                        match qr::render_terminal_qr(&url, ascii_qr) {
                            Ok(rendered) => eprint!("{}", rendered),
                            Err(e) => eprintln!("(Could not render QR: {})", e),
                        }
                        eprintln!("URL: {}\n", url);
                    }
                    LoginEvent::Success { account_name } => {
                        println!(
                            "{} Signed in to Steam as {}.",
                            style.green("ok:"),
                            style.bold(&account_name)
                        );
                    }
                    _ => {}
                })?;
            }
            Ok(())
        }

        Command::Logout => {
            sign_out_steam_with_sidecar(sidecar_override)?;
            println!("{} Signed out and cleared saved Steam session.", style.green("ok:"));
            Ok(())
        }

        Command::List {
            libraries,
            filter,
            json,
        } => {
            let libs = merge_libraries(&settings.custom_libraries, &libraries);
            let mut discovery = list_installed_games_core(&libs);
            if let Some(q) = filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let ql = q.to_ascii_lowercase();
                discovery.games.retain(|g| {
                    g.name.to_ascii_lowercase().contains(&ql)
                        || g.install_dir.to_ascii_lowercase().contains(&ql)
                        || g.app_id.to_string().contains(q)
                });
            }

            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&discovery).map_err(|e| e.to_string())?
                );
            } else if discovery.games.is_empty() {
                println!("No installed Steam games found.");
            } else {
                println!(
                    "{:<10} {:<40} {:<12} {:<10} {:<10} {}",
                    "APPID", "NAME", "BUILD", "SIZE", "FREE", "STATUS"
                );
                for g in &discovery.games {
                    let mut flags = Vec::new();
                    if g.has_pending_wal {
                        flags.push("WAL-RESUME");
                    }
                    if g.state_flags != 4 {
                        flags.push("UPDATE-QUEUED");
                    }
                    if g.branch != "public" && !g.branch.is_empty() {
                        flags.push(g.branch.as_str());
                    }
                    let status = if flags.is_empty() {
                        "ready".to_string()
                    } else {
                        flags.join(",")
                    };
                    let name: String = if g.name.chars().count() > 38 {
                        format!("{}..", g.name.chars().take(36).collect::<String>())
                    } else {
                        g.name.clone()
                    };
                    println!(
                        "{:<10} {:<40} {:<12} {:<10} {:<10} {}",
                        g.app_id,
                        name,
                        g.build_id,
                        format_bytes(g.size_on_disk),
                        format_bytes(g.drive_free_bytes),
                        status
                    );
                }
            }
            Ok(())
        }

        Command::DryRun {
            game,
            libraries,
            acf,
            branch,
            ram_budget,
            all_files,
            json,
        } => {
            if get_saved_steam_account().is_none() {
                return Err("Not signed in to Steam. Run `patchforge-cli login` first.".to_string());
            }
            let target = resolve_target_game(
                &game,
                acf.as_deref(),
                branch.as_deref(),
                &settings.custom_libraries,
                &libraries,
            )?;
            let ram = ram_budget.unwrap_or(settings.ram_budget_mb).clamp(512, 32768);

            let report = fetch_update_dry_run_core(
                &target,
                ram,
                &settings,
                sidecar_override,
                |DryRunEvent::Status(msg)| {
                    if !json {
                        eprintln!("{}", style.dim(&msg));
                    }
                },
            )?;

            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                );
            } else {
                print_dry_run_report(&report, all_files, style);
            }
            Ok(())
        }

        Command::Patch {
            game,
            dry_run,
            yes,
            turbo,
            full_verify,
            ram_budget,
            cache_dir,
            libraries,
            acf,
            branch,
            cdn_threads,
            io_window_mb,
            use_cached_plan,
            json,
        } => {
            let mut effective_settings = settings.clone();
            if let Some(cd) = cache_dir {
                effective_settings.custom_cache_dir = Some(cd.to_string_lossy().to_string());
            }
            if let Some(ct) = cdn_threads {
                effective_settings.cdn_threads = Some(ct.clamp(4, 64));
            }
            if let Some(io_mb) = io_window_mb {
                effective_settings.io_window_mb = Some(io_mb.clamp(8, 256));
            }
            let ram = ram_budget
                .unwrap_or(effective_settings.ram_budget_mb)
                .clamp(512, 32768);
            let use_turbo = turbo || effective_settings.fast_mode;
            let use_full_verify = full_verify || effective_settings.full_verify;

            let target = resolve_target_game(
                &game,
                acf.as_deref(),
                branch.as_deref(),
                &effective_settings.custom_libraries,
                &libraries,
            )?;

            if !use_cached_plan || dry_run {
                if get_saved_steam_account().is_none() {
                    return Err(
                        "Not signed in to Steam. Run `patchforge-cli login` first.".to_string(),
                    );
                }
                let report = fetch_update_dry_run_core(
                    &target,
                    ram,
                    &effective_settings,
                    sidecar_override,
                    |DryRunEvent::Status(msg)| {
                        if json {
                            println!(
                                "{}",
                                serde_json::json!({ "event": "dry_run_status", "message": msg })
                            );
                        } else {
                            eprintln!("{}", style.dim(&msg));
                        }
                    },
                )?;

                if json && dry_run {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                    );
                    return Ok(());
                } else if !json {
                    print_dry_run_report(&report, false, style);
                }

                if dry_run {
                    return Ok(());
                }

                if report.files.is_empty() {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "event": "complete",
                                "message": format!("{} is already up to date (build {}).", target.name, report.new_build_id)
                            })
                        );
                    }
                    return Ok(());
                }
            }

            if !yes {
                let mode_label = if use_turbo {
                    "TURBO MODE (NO WAL CRASH RECOVERY)"
                } else {
                    "Safe WAL mode"
                };
                let ok = confirm_prompt(&format!(
                    "Apply in-place patch to {} ({}) in {}",
                    target.name, target.app_id, mode_label
                ))?;
                if !ok {
                    eprintln!("Aborted by user.");
                    return Ok(());
                }
            }

            let mut progress = ProgressPrinter::new(style.is_tty() && !json, style.vt_enabled());
            let result_msg = execute_live_patch_core(
                &target,
                ram,
                use_full_verify,
                use_turbo,
                &effective_settings,
                sidecar_override,
                |ev| match ev {
                    PatchEvent::Status(msg) => {
                        if json {
                            println!(
                                "{}",
                                serde_json::json!({ "event": "status", "message": msg })
                            );
                        } else {
                            progress.finish_line();
                            eprintln!("{}", style.cyan(&msg));
                        }
                    }
                    PatchEvent::DownloadProgress {
                        done,
                        total,
                        speed_mb_s,
                        ..
                    } => {
                        if json {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "event": "download_progress",
                                    "done": done,
                                    "total": total,
                                    "speed_mb_s": speed_mb_s,
                                })
                            );
                        } else {
                            progress.update("download", "Steam CDN", done, total, speed_mb_s);
                        }
                    }
                    PatchEvent::ShiftProgress {
                        file,
                        file_index,
                        file_count,
                        overall_done,
                        overall_total,
                        speed_mb_s,
                        ..
                    } => {
                        if json {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "event": "shift_progress",
                                    "file": file,
                                    "file_index": file_index,
                                    "file_count": file_count,
                                    "done": overall_done,
                                    "total": overall_total,
                                    "speed_mb_s": speed_mb_s,
                                })
                            );
                        } else {
                            let label = format!("{}/{} {}", file_index, file_count, file);
                            progress.update(
                                "shift",
                                &label,
                                overall_done,
                                overall_total,
                                speed_mb_s,
                            );
                        }
                    }
                },
            );
            progress.finish_line();

            let msg = result_msg?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "event": "complete", "message": msg })
                );
            } else {
                println!("{} {}", style.green("ok:"), msg);
            }
            Ok(())
        }

        Command::ClearQueue {
            game,
            libraries,
            acf,
        } => {
            let target = resolve_target_game(
                &game,
                acf.as_deref(),
                None,
                &settings.custom_libraries,
                &libraries,
            )?;
            let msg = clear_steam_update_queue_core(&target)?;
            println!("{} {}", style.green("ok:"), msg);
            Ok(())
        }

        Command::SelfTest { size_mb, json } => {
            let clamped = size_mb.clamp(8, 256);
            if !json {
                eprintln!(
                    "{}",
                    style.cyan(&format!(
                        "Running {} MB synthetic crash-recovery benchmark...",
                        clamped
                    ))
                );
            }
            let res = run_synthetic_crash_benchmark(clamped).map_err(|e| e.to_string())?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "{} {:.0} MB test passed in {} ms ({:.0} MB/s)",
                    style.green("ok:"),
                    res.file_size_mb,
                    res.elapsed_ms,
                    res.throughput_mb_s
                );
                println!(
                    "  Extents coalesced : {} -> {} ({} cycle spill(s))",
                    res.raw_move_chunks, res.coalesced_extents, res.cycle_spills
                );
                println!(
                    "  WAL crash recovery: {}",
                    if res.simulated_crash_recovered {
                        style.green("recovered")
                    } else {
                        style.red("failed")
                    }
                );
                println!(
                    "  SHA-1 integrity   : {}",
                    if res.byte_exact_verified {
                        style.green("100% byte-exact")
                    } else {
                        style.red("mismatch")
                    }
                );
            }
            Ok(())
        }

        Command::Settings { action } => match action {
            SettingsAction::Show { json } => {
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?
                    );
                } else {
                    println!("RAM budget (MB)  : {}", settings.ram_budget_mb);
                    println!("Full SHA-1 verify: {}", settings.full_verify);
                    println!("Turbo mode       : {}", settings.fast_mode);
                    println!(
                        "CDN threads      : {}",
                        settings
                            .cdn_threads
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "auto (16 Safe / 32 Turbo)".to_string())
                    );
                    println!(
                        "I/O window (MB)  : {}",
                        settings
                            .io_window_mb
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "auto (32 Safe / 128 Turbo)".to_string())
                    );
                    println!(
                        "Custom cache dir : {}",
                        settings.custom_cache_dir.as_deref().unwrap_or("(default)")
                    );
                    println!("Custom libraries : {}", settings.custom_libraries.len());
                    for lib in &settings.custom_libraries {
                        println!("  - {}", lib);
                    }
                }
                Ok(())
            }
            SettingsAction::Set(args) => {
                let mut next = settings.clone();
                if let Some(mb) = args.ram_budget {
                    next.ram_budget_mb = mb;
                }
                if let Some(v) = args.full_verify {
                    next.full_verify = v;
                }
                if let Some(v) = args.fast_mode {
                    next.fast_mode = v;
                }
                if let Some(dir) = args.cache_dir {
                    next.custom_cache_dir = Some(dir.to_string_lossy().to_string());
                } else if args.reset_cache_dir {
                    next.custom_cache_dir = None;
                }
                if let Some(ct) = args.cdn_threads {
                    next.cdn_threads = Some(ct);
                } else if args.reset_cdn_threads {
                    next.cdn_threads = None;
                }
                if let Some(io_mb) = args.io_window_mb {
                    next.io_window_mb = Some(io_mb);
                } else if args.reset_io_window_mb {
                    next.io_window_mb = None;
                }
                let saved = save_settings(next)?;
                println!(
                    "{} Updated settings (ram={}MB, full_verify={}, fast_mode={}, cdn_threads={}, io_window_mb={}).",
                    style.green("ok:"),
                    saved.ram_budget_mb,
                    saved.full_verify,
                    saved.fast_mode,
                    saved
                        .cdn_threads
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "auto".to_string()),
                    saved
                        .io_window_mb
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "auto".to_string())
                );
                Ok(())
            }
            SettingsAction::AddLibrary { path } => {
                let raw = path.to_string_lossy().trim().to_string();
                if raw.is_empty() {
                    return Err("Library path cannot be empty.".to_string());
                }
                let mut next = settings.clone();
                if !next
                    .custom_libraries
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&raw))
                {
                    next.custom_libraries.push(raw.clone());
                    save_settings(next)?;
                }
                println!("{} Added custom library: {}", style.green("ok:"), raw);
                Ok(())
            }
            SettingsAction::RemoveLibrary { path } => {
                let mut next = settings.clone();
                let before = next.custom_libraries.len();
                next.custom_libraries
                    .retain(|p| !p.eq_ignore_ascii_case(&path));
                save_settings(next)?;
                if before == settings.custom_libraries.len() {
                    println!("No matching custom library found: {}", path);
                } else {
                    println!("{} Removed custom library: {}", style.green("ok:"), path);
                }
                Ok(())
            }
            SettingsAction::ClearCache => {
                let freed = clear_patch_cache_core(&settings)?;
                println!(
                    "{} Cleared chunk cache ({} freed).",
                    style.green("ok:"),
                    format_bytes(freed)
                );
                Ok(())
            }
        },

        Command::Diagnostics { app, stdout } => {
            let libs = merge_libraries(&settings.custom_libraries, &[]);
            let discovery = list_installed_games_core(&libs);
            let selected = match app {
                Some(ref q) => Some(find_game_by_query(&discovery.games, q)?.clone()),
                None => None,
            };
            if stdout {
                let report = patchforge_core::patcher::build_diagnostic_report_text(
                    selected.as_ref(),
                    &[],
                    None,
                    sidecar_override,
                );
                print!("{}", report);
            } else {
                let res = export_diagnostic_report_core(
                    selected.as_ref(),
                    &[],
                    None,
                    sidecar_override,
                    false,
                )?;
                println!(
                    "{} Saved redacted diagnostics to {}",
                    style.green("ok:"),
                    res.path
                );
            }
            Ok(())
        }

        Command::SelfUpdate { check: _, apply, json } => {
            if !apply {
                let summary = check_latest_release_core()?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?
                    );
                } else if summary.update_available {
                    println!(
                        "{} v{} is available (current v{}).",
                        style.cyan("Update available:"),
                        summary.latest_version,
                        summary.current_version
                    );
                    println!("  Install kind : {}", summary.install_kind.as_str());
                    if summary.auto_update_supported {
                        println!(
                            "  Asset        : {}",
                            summary.auto_update_asset.as_deref().unwrap_or("unknown")
                        );
                        println!("  Run `patchforge-cli self-update --apply` to update.");
                    } else {
                        println!("  Download     : {}", summary.release_url);
                    }
                } else {
                    println!(
                        "{} You are on the latest release (v{}).",
                        style.green("ok:"),
                        summary.current_version
                    );
                }
                return Ok(());
            }

            let mut progress = ProgressPrinter::new(style.is_tty() && !json, style.vt_enabled());
            let res = run_self_update(
                false,
                |ev| {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string())
                        );
                    } else if let Some(total) = ev.total_bytes {
                        progress.update(&ev.phase, &ev.message, ev.downloaded_bytes, total, 0.0);
                    } else {
                        progress.finish_line();
                        eprintln!("{}", style.cyan(&ev.message));
                    }
                },
                || {},
            )?;
            progress.finish_line();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "{} Verified {} (SHA-256 {}...). Update helper launched; exiting to complete swap.",
                    style.green("ok:"),
                    res.asset_name,
                    &res.sha256[..12.min(res.sha256.len())]
                );
            }
            Ok(())
        }

        Command::InstallPath { scope, quiet } => {
            let msg = path_install::install_to_path(scope)?;
            if !quiet {
                println!("{} {}", style.green("ok:"), msg);
            }
            Ok(())
        }

        Command::UninstallPath { scope, quiet } => {
            let msg = path_install::uninstall_from_path(scope)?;
            if !quiet {
                println!("{} {}", style.green("ok:"), msg);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::args::{Cli, Command};
    use clap::Parser;

    #[test]
    fn parses_core_cli_subcommands_and_flags() {
        let cli = Cli::try_parse_from([
            "patchforge-cli",
            "--no-color",
            "patch",
            "2399830",
            "--yes",
            "--turbo",
            "--ram-budget",
            "4096",
            "--json",
        ])
        .unwrap();
        assert!(cli.no_color);
        match cli.command {
            Command::Patch {
                game,
                yes,
                turbo,
                ram_budget,
                json,
                ..
            } => {
                assert_eq!(game, "2399830");
                assert!(yes);
                assert!(turbo);
                assert_eq!(ram_budget, Some(4096));
                assert!(json);
            }
            _ => panic!("expected Patch command"),
        }

        let login = Cli::try_parse_from([
            "patchforge-cli",
            "login",
            "--credentials",
            "--username",
            "demo_user",
        ])
        .unwrap();
        match login.command {
            Command::Login {
                credentials,
                username,
                ..
            } => {
                assert!(credentials);
                assert_eq!(username.as_deref(), Some("demo_user"));
            }
            _ => panic!("expected Login command"),
        }

        let adv = Cli::try_parse_from([
            "patchforge-cli",
            "patch",
            "2399830",
            "--acf",
            "/tmp/appmanifest_2399830.acf",
            "--branch",
            "beta",
            "--cdn-threads",
            "24",
            "--io-window-mb",
            "64",
        ])
        .unwrap();
        match adv.command {
            Command::Patch {
                acf,
                branch,
                cdn_threads,
                io_window_mb,
                ..
            } => {
                assert_eq!(
                    acf.as_deref(),
                    Some(std::path::Path::new("/tmp/appmanifest_2399830.acf"))
                );
                assert_eq!(branch.as_deref(), Some("beta"));
                assert_eq!(cdn_threads, Some(24));
                assert_eq!(io_window_mb, Some(64));
            }
            _ => panic!("expected Patch command"),
        }
    }
}
