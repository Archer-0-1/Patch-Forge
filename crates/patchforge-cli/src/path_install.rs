use clap::ValueEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PathScope {
    /// Current user (HKCU\Environment\Path on Windows; ~/.local/bin symlink on Linux — no admin/sudo)
    User,
    /// System-wide (HKLM\...\Environment\Path on Windows; /usr/local/bin symlink on Linux — requires admin/sudo)
    Machine,
}

fn normalize_entry(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(['\\', '/']);
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

/// Appends `dir` to a `;`-delimited Windows PATH string if not already present.
/// Returns `(new_path, changed)`.
#[allow(dead_code)]
pub fn add_path_entry(current: &str, dir: &str) -> (String, bool) {
    let clean_dir = dir.trim().trim_end_matches(['\\', '/']);
    if clean_dir.is_empty() {
        return (current.to_string(), false);
    }
    let target_norm = normalize_entry(clean_dir);
    let parts: Vec<&str> = current
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.iter().any(|p| normalize_entry(p) == target_norm) {
        return (current.to_string(), false);
    }
    let mut updated: Vec<&str> = parts;
    updated.push(clean_dir);
    (updated.join(";"), true)
}

/// Removes all occurrences of `dir` from a `;`-delimited Windows PATH string.
/// Returns `(new_path, changed)`.
#[allow(dead_code)]
pub fn remove_path_entry(current: &str, dir: &str) -> (String, bool) {
    let target_norm = normalize_entry(dir);
    if target_norm.is_empty() {
        return (current.to_string(), false);
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut removed = false;
    for part in current.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if normalize_entry(trimmed) == target_norm {
            removed = true;
        } else {
            kept.push(trimmed);
        }
    }
    if removed {
        (kept.join(";"), true)
    } else {
        (current.to_string(), false)
    }
}

#[cfg(windows)]
fn strip_verbatim(p: &std::path::Path) -> std::path::PathBuf {
    let s = p.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        if !stripped.to_ascii_uppercase().starts_with("UNC\\") {
            return std::path::PathBuf::from(stripped);
        }
    }
    p.to_path_buf()
}

#[cfg(windows)]
fn broadcast_environment_change() {
    const HWND_BROADCAST: isize = 0xffff;
    const WM_SETTINGCHANGE: u32 = 0x001a;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;

    extern "system" {
        fn SendMessageTimeoutW(
            hwnd: isize,
            msg: u32,
            wparam: usize,
            lparam: *const u16,
            flags: u32,
            timeout: u32,
            result: *mut usize,
        ) -> isize;
    }

    let wide: Vec<u16> = "Environment".encode_utf16().chain(std::iter::once(0)).collect();
    let mut res: usize = 0;
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            wide.as_ptr(),
            SMTO_ABORTIFHUNG,
            2000,
            &mut res,
        );
    }
}

#[cfg(windows)]
fn decode_reg_string(val: &winreg::RegValue) -> String {
    let bytes = &val.bytes;
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

#[cfg(windows)]
fn encode_reg_string(s: &str, vtype: winreg::enums::RegType) -> winreg::RegValue {
    let bytes: Vec<u8> = s
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(|u| u.to_le_bytes())
        .collect();
    winreg::RegValue { bytes, vtype }
}

#[cfg(windows)]
fn open_env_key(scope: PathScope, write: bool) -> Result<winreg::RegKey, String> {
    use winreg::enums::*;
    use winreg::RegKey;

    let flags = if write { KEY_READ | KEY_WRITE } else { KEY_READ };
    let (hive, subkey) = match scope {
        PathScope::User => (RegKey::predef(HKEY_CURRENT_USER), "Environment"),
        PathScope::Machine => (
            RegKey::predef(HKEY_LOCAL_MACHINE),
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        ),
    };
    hive.open_subkey_with_flags(subkey, flags).map_err(|e| {
        if matches!(scope, PathScope::Machine) {
            format!("Cannot open system PATH registry key ({}). Run elevated or use --scope user.", e)
        } else {
            format!("Cannot open user PATH registry key: {}", e)
        }
    })
}

#[cfg(windows)]
pub fn install_to_path(scope: PathScope) -> Result<String, String> {
    use winreg::enums::RegType;

    let exe = strip_verbatim(
        &std::env::current_exe().map_err(|e| format!("Cannot locate patchforge-cli.exe: {}", e))?,
    );
    let dir = exe
        .parent()
        .ok_or_else(|| "Cannot determine executable directory.".to_string())?;
    let dir_str = dir.to_string_lossy().to_string();

    let key = open_env_key(scope, true)?;
    let (current, vtype) = match key.get_raw_value("Path") {
        Ok(raw) => (decode_reg_string(&raw), raw.vtype),
        Err(_) => (String::new(), RegType::REG_EXPAND_SZ),
    };
    let (updated, changed) = add_path_entry(&current, &dir_str);
    if changed {
        let out_type = if matches!(vtype, RegType::REG_SZ | RegType::REG_EXPAND_SZ) {
            vtype
        } else {
            RegType::REG_EXPAND_SZ
        };
        key.set_raw_value("Path", &encode_reg_string(&updated, out_type))
            .map_err(|e| format!("Failed updating PATH: {}", e))?;
        broadcast_environment_change();
        Ok(format!(
            "Added '{}' to {:?} PATH. Open a new terminal to run `patchforge-cli`.",
            dir_str, scope
        ))
    } else {
        Ok(format!("'{}' is already in {:?} PATH.", dir_str, scope))
    }
}

#[cfg(windows)]
pub fn uninstall_from_path(scope: PathScope) -> Result<String, String> {
    use winreg::enums::RegType;

    let exe = strip_verbatim(
        &std::env::current_exe().map_err(|e| format!("Cannot locate patchforge-cli.exe: {}", e))?,
    );
    let dir = exe
        .parent()
        .ok_or_else(|| "Cannot determine executable directory.".to_string())?;
    let dir_str = dir.to_string_lossy().to_string();

    let key = open_env_key(scope, true)?;
    let Ok(raw) = key.get_raw_value("Path") else {
        return Ok(format!("PATH not set for {:?} scope.", scope));
    };
    let current = decode_reg_string(&raw);
    let (updated, changed) = remove_path_entry(&current, &dir_str);
    if changed {
        let out_type = if matches!(raw.vtype, RegType::REG_SZ | RegType::REG_EXPAND_SZ) {
            raw.vtype
        } else {
            RegType::REG_EXPAND_SZ
        };
        key.set_raw_value("Path", &encode_reg_string(&updated, out_type))
            .map_err(|e| format!("Failed updating PATH: {}", e))?;
        broadcast_environment_change();
        Ok(format!("Removed '{}' from {:?} PATH.", dir_str, scope))
    } else {
        Ok(format!("'{}' was not present in {:?} PATH.", dir_str, scope))
    }
}

#[cfg(not(windows))]
fn link_target_dir(scope: PathScope) -> Result<std::path::PathBuf, String> {
    match scope {
        PathScope::User => {
            let home = std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .ok_or_else(|| "HOME environment variable is not set.".to_string())?;
            Ok(home.join(".local").join("bin"))
        }
        PathScope::Machine => Ok(std::path::PathBuf::from("/usr/local/bin")),
    }
}

#[cfg(not(windows))]
pub fn install_to_path(scope: PathScope) -> Result<String, String> {
    use std::os::unix::fs::symlink;

    let exe = std::env::current_exe()
        .map_err(|e| format!("Cannot locate patchforge-cli: {}", e))?
        .canonicalize()
        .map_err(|e| format!("Cannot resolve patchforge-cli path: {}", e))?;
    let bin_dir = link_target_dir(scope)?;
    std::fs::create_dir_all(&bin_dir).map_err(|e| {
        if matches!(scope, PathScope::Machine) {
            format!(
                "Cannot write to {} ({}). Re-run with sudo or use default `--scope user`.",
                bin_dir.display(),
                e
            )
        } else {
            format!("Cannot create {}: {}", bin_dir.display(), e)
        }
    })?;
    let link_path = bin_dir.join("patchforge-cli");
    if link_path.symlink_metadata().is_ok() {
        std::fs::remove_file(&link_path).map_err(|e| {
            format!(
                "Cannot replace existing {} ({}).",
                link_path.display(),
                e
            )
        })?;
    }
    symlink(&exe, &link_path).map_err(|e| {
        format!(
            "Failed creating symlink {} -> {}: {}",
            link_path.display(),
            exe.display(),
            e
        )
    })?;

    let mut msg = format!(
        "Linked {} -> {}.",
        link_path.display(),
        exe.display()
    );
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let in_path = std::env::split_paths(&path_var).any(|p| p == bin_dir);
    if !in_path {
        msg.push_str(&format!(
            "\nNote: {} is not currently in your PATH. Add this to ~/.bashrc or ~/.zshrc:\n  export PATH=\"{}:$PATH\"",
            bin_dir.display(),
            bin_dir.display()
        ));
    }
    Ok(msg)
}

#[cfg(not(windows))]
pub fn uninstall_from_path(scope: PathScope) -> Result<String, String> {
    let bin_dir = link_target_dir(scope)?;
    let link_path = bin_dir.join("patchforge-cli");
    let Ok(meta) = link_path.symlink_metadata() else {
        return Ok(format!("{} does not exist.", link_path.display()));
    };
    if !meta.file_type().is_symlink() {
        return Err(format!(
            "{} is a regular file, not a symlink created by install-path; leaving untouched.",
            link_path.display()
        ));
    }
    let target = std::fs::read_link(&link_path).map_err(|e| e.to_string())?;
    let target_name = target.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if target_name != "patchforge-cli" {
        return Err(format!(
            "{} points to unexpected target {}; leaving untouched.",
            link_path.display(),
            target.display()
        ));
    }
    std::fs::remove_file(&link_path)
        .map_err(|e| format!("Failed removing {}: {}", link_path.display(), e))?;
    Ok(format!("Removed symlink {}.", link_path.display()))
}

#[cfg(test)]
mod tests {
    use super::{add_path_entry, remove_path_entry};

    #[test]
    fn add_and_remove_path_entries_handle_dedup_trailing_slashes_and_long_paths() {
        let base = format!(
            r"C:\Windows\System32;{};C:\Tools\bin",
            (0..80)
                .map(|i| format!(r"C:\Program Files\LongFolderNameNumber{:03}\bin", i))
                .collect::<Vec<_>>()
                .join(";")
        );
        assert!(base.len() > 2048);

        let (added, changed) = add_path_entry(&base, r"C:\Users\Demo\AppData\Local\PatchForge\");
        assert!(changed);
        assert!(added.ends_with(r";C:\Users\Demo\AppData\Local\PatchForge"));
        assert!(added.len() > base.len());

        // Idempotent (case-insensitive + slash-insensitive on Windows)
        let (_again, changed_again) =
            add_path_entry(&added, r"C:\Users\Demo\AppData\Local\PatchForge");
        assert!(!changed_again);
        #[cfg(windows)]
        {
            let (_ci, changed_ci) =
                add_path_entry(&added, r"c:\users\demo\appdata\local\patchforge/");
            assert!(!changed_ci);
        }

        let (removed, did_remove) =
            remove_path_entry(&added, r"C:\Users\Demo\AppData\Local\PatchForge");
        assert!(did_remove);
        assert_eq!(removed, base);
        let (_none, did_remove_again) =
            remove_path_entry(&removed, r"C:\Users\Demo\AppData\Local\PatchForge");
        assert!(!did_remove_again);
    }
}
