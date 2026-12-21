use crate::config::{append_runtime_log, session_file_path, which_in_path};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static ACTIVE_LOGIN_PID: Mutex<Option<u32>> = Mutex::new(None);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SidecarEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: serde_json::Value,
}

pub fn sidecar_binary_display_name() -> &'static str {
    if cfg!(windows) {
        "SteamSidecar.exe"
    } else {
        "SteamSidecar"
    }
}

pub fn sidecar_command(path: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

pub fn find_sidecar_exe(override_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = override_path {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }

    if let Ok(env_path) = std::env::var("PATCHFORGE_SIDECAR") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }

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

            #[cfg(unix)]
            {
                candidates.push(dir.join("../lib/patchforge/SteamSidecar"));
                candidates.push(dir.join("../libexec/patchforge/SteamSidecar"));
                candidates.push(dir.join("../lib/PatchForge/SteamSidecar"));
            }
        }
    }

    #[cfg(unix)]
    {
        candidates.push(PathBuf::from("/usr/lib/patchforge/SteamSidecar"));
        candidates.push(PathBuf::from("/usr/libexec/patchforge/SteamSidecar"));
    }

    #[cfg(debug_assertions)]
    {
        for name in names {
            candidates.push(PathBuf::from("binaries").join(name));
            candidates.push(PathBuf::from("src-tauri").join("binaries").join(name));
        }
    }

    if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
        return Some(found);
    }

    which_in_path(names[0])
}

pub fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .output();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .output();
    }
}

pub fn cancel_active_sidecar() -> Result<(), String> {
    if let Ok(mut guard) = ACTIVE_LOGIN_PID.lock() {
        if let Some(pid) = guard.take() {
            kill_pid(pid);
        }
    }
    Ok(())
}

pub fn format_sidecar_failure(context: &str, exit_code: Option<i32>, stderr_text: &str) -> String {
    let tail = stderr_text.trim();
    if tail.is_empty() {
        format!(
            "{} (exit code {:?}). Ensure you are signed in and connected to Steam.",
            context, exit_code
        )
    } else {
        let short: String = tail
            .lines()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        format!("{} (exit {:?}): {}", context, exit_code, short)
    }
}

pub fn run_sidecar_streaming<F>(
    child: Child,
    expected_terminal_event: &str,
    track_login_pid: bool,
    mut on_event: F,
) -> Result<Option<serde_json::Value>, String>
where
    F: FnMut(&SidecarEvent),
{
    run_sidecar_interactive(child, expected_terminal_event, track_login_pid, |ev, _stdin| {
        on_event(ev);
        Ok(None)
    })
}

/// Streams JSON-line events from `SteamSidecar` while optionally writing JSON responses back to
/// the child's stdin (used by `login-credentials` for Steam Guard code prompts).
pub fn run_sidecar_interactive<F>(
    mut child: Child,
    expected_terminal_event: &str,
    track_login_pid: bool,
    mut on_event: F,
) -> Result<Option<serde_json::Value>, String>
where
    F: FnMut(&SidecarEvent, bool) -> Result<Option<String>, String>,
{
    if track_login_pid {
        if let Ok(mut guard) = ACTIVE_LOGIN_PID.lock() {
            *guard = Some(child.id());
        }
    }

    let mut stdin = child.stdin.take();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Sidecar stdout pipe unavailable".to_string())?;
    let stderr = child.stderr.take();

    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(se) = stderr {
            let _ = BufReader::new(se).read_to_string(&mut buf);
        }
        buf
    });

    let mut terminal_payload: Option<serde_json::Value> = None;
    let mut sidecar_err: Option<String> = None;
    let mut callback_err: Option<String> = None;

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
            match on_event(&ev, stdin.is_some()) {
                Ok(Some(reply_line)) => {
                    if let Some(ref mut si) = stdin {
                        if let Err(e) = writeln!(si, "{}", reply_line).and_then(|_| si.flush()) {
                            callback_err = Some(format!("Failed sending response to sidecar: {}", e));
                            let _ = child.kill();
                            break;
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    callback_err = Some(e);
                    let _ = child.kill();
                    break;
                }
            }
        }
    }

    drop(stdin);
    let status = child.wait().map_err(|e| e.to_string())?;
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if track_login_pid {
        if let Ok(mut guard) = ACTIVE_LOGIN_PID.lock() {
            *guard = None;
        }
    }

    if let Some(err) = callback_err {
        return Err(err);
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
            &format!(
                "SteamSidecar exited without '{}' confirmation",
                expected_terminal_event
            ),
            status.code(),
            &stderr_text,
        );
        append_runtime_log("ERROR", &msg);
        return Err(msg);
    }

    Ok(terminal_payload)
}

/// Clears any saved Steam session token from both `session.json` and (on Linux) the FreeDesktop
/// Secret Service keyring via `SteamSidecar logout`.
pub fn sign_out_steam_with_sidecar(override_path: Option<&Path>) -> Result<(), String> {
    if let Some(sidecar) = find_sidecar_exe(override_path) {
        if let Ok(child) = sidecar_command(&sidecar)
            .arg("logout")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            let _ = run_sidecar_streaming(child, "logout_success", false, |_| {});
        }
    }

    let p = session_file_path();
    if p.exists() {
        std::fs::remove_file(p).map_err(|e| e.to_string())?;
    }
    Ok(())
}
