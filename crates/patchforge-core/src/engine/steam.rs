use crate::engine::wal::rename_with_retry;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use sysinfo::{Disks, ProcessRefreshKind, RefreshKind, System};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledGame {
    pub app_id: u32,
    pub name: String,
    pub install_dir: String,
    pub full_install_path: String,
    pub library_path: String,
    pub acf_path: String,
    pub build_id: String,
    pub size_on_disk: u64,
    pub installed_depots: HashMap<u32, String>,
    pub has_pending_wal: bool,
    pub state_flags: u32,
    pub branch: String,
    pub drive_free_bytes: u64,
    #[serde(default)]
    pub disabled_dlcs: Vec<u32>,
    #[serde(default)]
    pub depot_dlc_app_ids: HashMap<u32, u32>,
    #[serde(default)]
    pub has_steam_staged_update: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteamDiscoveryResult {
    pub steam_root: Option<String>,
    pub libraries: Vec<String>,
    pub games: Vec<InstalledGame>,
}

/// Normalizes a path string for deduplication across Windows and Unix.
/// On Unix, preserves `"/"` for the root filesystem so mount lookups never collapse to `""`.
pub fn normalize_path_key(p: &Path) -> String {
    let raw = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = raw.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        s.strip_prefix(r"\\?\")
            .unwrap_or(&s)
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        if s.len() > 1 {
            let trimmed = s.trim_end_matches('/');
            if trimmed.is_empty() {
                "/".to_string()
            } else {
                trimmed.to_string()
            }
        } else {
            s
        }
    }
}

/// Returns true when `target_key` equals `mount_key` or resides inside it on a path boundary
/// (preventing `/mnt/games2` from matching `/mnt/game` and ensuring Unix `/` matches all paths).
pub fn path_matches_mount(target_key: &str, mount_key: &str) -> bool {
    if mount_key.is_empty() {
        return false;
    }
    if target_key == mount_key {
        return true;
    }
    #[cfg(windows)]
    {
        target_key.len() > mount_key.len()
            && target_key.starts_with(mount_key)
            && target_key.as_bytes()[mount_key.len()] == b'\\'
    }
    #[cfg(not(windows))]
    {
        if mount_key == "/" {
            return target_key.starts_with('/');
        }
        target_key.len() > mount_key.len()
            && target_key.starts_with(mount_key)
            && target_key.as_bytes()[mount_key.len()] == b'/'
    }
}

/// Checks whether `steam.exe` (Windows) or Steam client (`steam` / `/ubuntu12_32/steam` on Unix)
/// is currently running, without false-matching `SteamSidecar`.
pub fn is_steam_running() -> bool {
    #[cfg(windows)]
    let refresh = RefreshKind::new().with_processes(ProcessRefreshKind::new());
    #[cfg(not(windows))]
    let refresh = RefreshKind::new()
        .with_processes(ProcessRefreshKind::new().with_exe(sysinfo::UpdateKind::OnlyIfNotSet));

    let mut sys = System::new_with_specifics(refresh);
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    sys.processes().values().any(|p| {
        let name = p.name().to_string_lossy().to_ascii_lowercase();
        #[cfg(windows)]
        {
            name == "steam.exe"
        }
        #[cfg(not(windows))]
        {
            if name == "steam" {
                return true;
            }
            p.exe()
                .map(|e| {
                    let s = e.to_string_lossy();
                    s.ends_with("/ubuntu12_32/steam") || s.ends_with("/ubuntu12_64/steam")
                })
                .unwrap_or(false)
        }
    })
}

/// Converts a Wine/Proton argument like `Z:\home\user\game\foo.exe` into `/home/user/game/foo.exe`.
#[cfg(not(windows))]
fn normalize_wine_arg_path(arg: &str) -> Option<String> {
    let trimmed = arg.trim().trim_matches('"');
    if trimmed.len() >= 3
        && trimmed.as_bytes()[0].eq_ignore_ascii_case(&b'z')
        && trimmed.as_bytes()[1] == b':'
        && matches!(trimmed.as_bytes()[2], b'\\' | b'/')
    {
        let converted = trimmed[2..].replace('\\', "/");
        Some(converted)
    } else if trimmed.starts_with('/') {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Returns names of any running processes whose executable, cwd, or Proton/Wine command line
/// resides inside `install_dir`.
pub fn find_running_game_processes(install_dir: &Path) -> Vec<String> {
    let install_key = normalize_path_key(install_dir);
    if install_key.is_empty() {
        return Vec::new();
    }
    let mut sys = System::new_with_specifics(
        RefreshKind::new().with_processes(ProcessRefreshKind::everything()),
    );
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);

    let mut found = HashSet::new();
    for p in sys.processes().values() {
        let mut matched = false;
        if let Some(exe) = p.exe() {
            let exe_key = normalize_path_key(exe);
            if path_matches_mount(&exe_key, &install_key) {
                matched = true;
            }
        }
        #[cfg(not(windows))]
        if !matched {
            if let Some(cwd) = p.cwd() {
                let cwd_key = normalize_path_key(cwd);
                if path_matches_mount(&cwd_key, &install_key) {
                    matched = true;
                }
            }
            if !matched {
                for raw_arg in p.cmd() {
                    let arg = raw_arg.to_string_lossy();
                    if let Some(candidate) = normalize_wine_arg_path(&arg) {
                        let cand_key = normalize_path_key(Path::new(&candidate));
                        if path_matches_mount(&cand_key, &install_key) {
                            matched = true;
                            break;
                        }
                    }
                }
            }
        }
        if matched {
            found.insert(p.name().to_string_lossy().to_string());
        }
    }
    let mut list: Vec<String> = found.into_iter().collect();
    list.sort();
    list
}

/// Returns the longest-matching mounted volume key for `path`, if detectable.
pub fn mount_point_key_for_path(path: &Path) -> Option<String> {
    let probe = if path.exists() {
        path.to_path_buf()
    } else {
        path.ancestors()
            .find(|a| a.exists())
            .map(|a| a.to_path_buf())
            .unwrap_or_else(|| path.to_path_buf())
    };
    let target_key = normalize_path_key(&probe);
    let disks = Disks::new_with_refreshed_list();
    let mut best_len = 0usize;
    let mut best_key: Option<String> = None;

    for disk in disks.list() {
        let mount_key = normalize_path_key(disk.mount_point());
        if path_matches_mount(&target_key, &mount_key) && mount_key.len() >= best_len {
            best_len = mount_key.len();
            best_key = Some(mount_key);
        }
    }
    best_key
}

/// Returns true when both paths reside on the same disk volume.
pub fn same_volume(a: &Path, b: &Path) -> bool {
    match (mount_point_key_for_path(a), mount_point_key_for_path(b)) {
        (Some(ma), Some(mb)) => ma == mb,
        _ => false,
    }
}

/// Queries available free bytes on the volume containing `path` using a pre-refreshed `Disks` snapshot.
fn free_space_for_path_with_disks(path: &Path, disks: &Disks) -> u64 {
    let probe = if path.exists() {
        path.to_path_buf()
    } else {
        path.ancestors()
            .find(|a| a.exists())
            .map(|a| a.to_path_buf())
            .unwrap_or_else(|| path.to_path_buf())
    };
    let target_key = normalize_path_key(&probe);
    let mut best_len = 0usize;
    let mut best_free = 0u64;

    for disk in disks.list() {
        let mount_key = normalize_path_key(disk.mount_point());
        if path_matches_mount(&target_key, &mount_key) && mount_key.len() >= best_len {
            best_len = mount_key.len();
            best_free = disk.available_space();
        }
    }
    best_free
}

/// Queries available free bytes on the volume containing `path`.
pub fn free_space_for_path(path: &Path) -> u64 {
    let disks = Disks::new_with_refreshed_list();
    free_space_for_path_with_disks(path, &disks)
}

/// Fails with an actionable message if `appmanifest_<appid>.acf` is missing or not writable.
pub fn check_acf_writable(acf_path: &Path) -> Result<()> {
    if !acf_path.exists() {
        anyhow::bail!(
            "Steam manifest {:?} was not found. Refresh to rescan your Steam libraries.",
            acf_path
        );
    }
    let meta = fs::metadata(acf_path)?;
    if meta.permissions().readonly() {
        #[cfg(windows)]
        anyhow::bail!(
            "Steam manifest {:?} is marked Read-Only. Right-click it -> Properties -> uncheck Read-only so PatchForge can update Steam after patching.",
            acf_path
        );
        #[cfg(not(windows))]
        anyhow::bail!(
            "Steam manifest {:?} is read-only. Fix permissions with `chmod u+w {:?}` so PatchForge can update Steam after patching.",
            acf_path,
            acf_path
        );
    }
    if let Err(e) = fs::OpenOptions::new().write(true).open(acf_path) {
        #[cfg(windows)]
        anyhow::bail!(
            "Steam manifest {:?} is not writable ({}). Check file permissions or ownership so PatchForge can update Steam after patching.",
            acf_path,
            e
        );
        #[cfg(not(windows))]
        anyhow::bail!(
            "Steam manifest {:?} is not writable ({}). Check file ownership/permissions (e.g. `chmod u+w {:?}`).",
            acf_path,
            e,
            acf_path
        );
    }
    Ok(())
}

/// Locates all discovered Steam root directories (handles native, Debian, Flatpak, and Snap on Linux).
pub fn find_steam_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_root = |p: PathBuf| {
        if !p.join("steamapps").exists() {
            return;
        }
        let key = normalize_path_key(&p);
        if !key.is_empty() && seen.insert(key) {
            roots.push(p);
        }
    };

    if let Some(env_roots) = std::env::var_os("PATCHFORGE_STEAM_ROOT") {
        for p in std::env::split_paths(&env_roots) {
            if !p.as_os_str().is_empty() {
                push_root(p);
            }
        }
    }

    #[cfg(windows)]
    {
        use winreg::enums::*;
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(key) = hkcu.open_subkey("Software\\Valve\\Steam") {
            if let Ok(path) = key.get_value::<String, _>("SteamPath") {
                push_root(PathBuf::from(path));
            }
        }

        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        for subkey in [
            "SOFTWARE\\WOW6432Node\\Valve\\Steam",
            "SOFTWARE\\Valve\\Steam",
        ] {
            if let Ok(key) = hklm.open_subkey(subkey) {
                if let Ok(path) = key.get_value::<String, _>("InstallPath") {
                    push_root(PathBuf::from(path));
                }
            }
        }

        for drive in b'C'..=b'Z' {
            let dl = drive as char;
            for suffix in [
                r"Program Files (x86)\Steam",
                r"Program Files\Steam",
                r"Steam",
            ] {
                push_root(PathBuf::from(format!(r"{}:\{}", dl, suffix)));
            }
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(home) = dirs::home_dir() {
            for rel in [
                ".local/share/Steam",
                ".steam/steam",
                ".steam/root",
                ".steam/debian-installation",
                ".var/app/com.valvesoftware.Steam/.local/share/Steam",
                ".var/app/com.valvesoftware.Steam/.steam/steam",
                "snap/steam/common/.local/share/Steam",
            ] {
                push_root(home.join(rel));
            }
        }
    }

    roots
}

/// Locates the primary root Steam installation directory.
pub fn find_steam_root() -> Option<PathBuf> {
    find_steam_roots().into_iter().next()
}

/// Extracts all Steam library folders from `libraryfolders.vdf` across every discovered Steam root,
/// merging optional custom folders, and deduplicating cleanly by normalized filesystem path.
pub fn discover_steam_libraries_with_extra(extra_libs: &[PathBuf]) -> Vec<PathBuf> {
    let mut libs: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_lib = |candidate: PathBuf| {
        if !candidate.exists() {
            return;
        }
        let key = normalize_path_key(&candidate);
        if !key.is_empty() && seen.insert(key) {
            libs.push(candidate);
        }
    };

    for root in find_steam_roots() {
        let vdf_path = root.join("steamapps").join("libraryfolders.vdf");
        push_lib(root);

        if let Ok(content) = fs::read_to_string(&vdf_path) {
            for line in content.lines() {
                if let Some((k, v)) = parse_kv_line(line) {
                    if k.eq_ignore_ascii_case("path") || k.chars().all(|c| c.is_ascii_digit()) {
                        let raw = v.replace("\\\\", "\\");
                        let p = PathBuf::from(raw);
                        if p.join("steamapps").exists() || k.eq_ignore_ascii_case("path") {
                            push_lib(p);
                        }
                    }
                }
            }
        }
    }

    for extra in extra_libs {
        push_lib(extra.clone());
    }

    libs
}

pub fn discover_steam_libraries() -> Vec<PathBuf> {
    discover_steam_libraries_with_extra(&[])
}

pub fn discover_installed_games_with_extra(extra_libs: &[PathBuf]) -> SteamDiscoveryResult {
    let steam_root = find_steam_root().map(|p| p.to_string_lossy().to_string());
    let lib_paths = discover_steam_libraries_with_extra(extra_libs);
    let libraries: Vec<String> = lib_paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();

    let active_wal_set = load_active_wal_dirs();
    let disks = Disks::new_with_refreshed_list();
    let mut games = Vec::new();
    let mut seen_acfs: HashSet<(u32, String)> = HashSet::new();

    for lib in &lib_paths {
        let steamapps = lib.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if fname.starts_with("appmanifest_") && fname.ends_with(".acf") {
                if let Ok(mut game) = parse_appmanifest_with_disks(&path, lib, Some(&disks)) {
                    let key = (game.app_id, normalize_path_key(&path));
                    if game.app_id == 0 || !seen_acfs.insert(key) {
                        continue;
                    }
                    if !game.has_pending_wal {
                        let install_key = normalize_path_key(Path::new(&game.full_install_path));
                        if active_wal_set.contains(&install_key) {
                            game.has_pending_wal = true;
                        }
                    }
                    games.push(game);
                }
            }
        }
    }

    games.sort_by(|a, b| {
        let a_ark = a.app_id == 2399830;
        let b_ark = b.app_id == 2399830;
        b_ark
            .cmp(&a_ark)
            .then_with(|| b.has_pending_wal.cmp(&a.has_pending_wal))
            .then_with(|| b.size_on_disk.cmp(&a.size_on_disk))
    });

    SteamDiscoveryResult {
        steam_root,
        libraries,
        games,
    }
}

/// Scans all discovered Steam libraries for installed games, sorting ARK: Survival Ascended (2399830) first.
pub fn discover_installed_games() -> Vec<InstalledGame> {
    discover_installed_games_with_extra(&[]).games
}

fn parse_kv_line(line: &str) -> Option<(&str, &str)> {
    let parts: Vec<&str> = line.trim().split('"').collect();
    if parts.len() >= 4 {
        Some((parts[1], parts[3]))
    } else {
        None
    }
}

pub fn parse_appmanifest(acf_path: &Path, library_path: &Path) -> Result<InstalledGame> {
    parse_appmanifest_with_disks(acf_path, library_path, None)
}

fn parse_appmanifest_with_disks(
    acf_path: &Path,
    library_path: &Path,
    disks: Option<&Disks>,
) -> Result<InstalledGame> {
    let text = fs::read_to_string(acf_path)?;
    let mut app_id = 0u32;
    let mut name = String::new();
    let mut install_dir = String::new();
    let mut build_id = String::new();
    let mut size_on_disk = 0u64;
    let mut state_flags = 4u32;
    let mut branch = "public".to_string();
    let mut installed_depots = HashMap::new();
    let mut depot_dlc_app_ids = HashMap::new();
    let mut disabled_dlc_set = HashSet::new();
    let mut has_steam_staged_update = false;

    let mut in_installed_depots = false;
    let mut in_staged_depots = false;
    let mut in_user_config = false;
    let mut current_depot: Option<u32> = None;
    let mut brace_depth = 0i32;
    let mut depots_depth = 0i32;
    let mut staged_depth = 0i32;
    let mut user_cfg_depth = 0i32;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "{" {
            brace_depth += 1;
            continue;
        }
        if trimmed == "}" {
            brace_depth -= 1;
            if in_installed_depots && brace_depth < depots_depth {
                in_installed_depots = false;
            }
            if in_staged_depots && brace_depth < staged_depth {
                in_staged_depots = false;
            }
            if in_user_config && brace_depth < user_cfg_depth {
                in_user_config = false;
            }
            if current_depot.is_some() && brace_depth == depots_depth {
                current_depot = None;
            }
            continue;
        }

        if trimmed == "\"InstalledDepots\"" && brace_depth == 1 {
            in_installed_depots = true;
            depots_depth = brace_depth + 1;
            continue;
        }
        if trimmed == "\"StagedDepots\"" && brace_depth == 1 {
            in_staged_depots = true;
            staged_depth = brace_depth + 1;
            continue;
        }
        if (trimmed == "\"UserConfig\"" || trimmed == "\"MountedConfig\"") && brace_depth == 1 {
            in_user_config = true;
            user_cfg_depth = brace_depth + 1;
            continue;
        }

        if in_staged_depots {
            if trimmed.starts_with('"') {
                has_steam_staged_update = true;
            }
            continue;
        }

        if in_installed_depots {
            if current_depot.is_none() && trimmed.starts_with('"') && trimmed.ends_with('"') {
                if let Ok(id) = trimmed.trim_matches('"').parse::<u32>() {
                    current_depot = Some(id);
                }
            } else if let Some(depot_id) = current_depot {
                if let Some((k, v)) = parse_kv_line(trimmed) {
                    if k == "manifest" {
                        installed_depots.insert(depot_id, v.to_string());
                    } else if k.eq_ignore_ascii_case("dlcappid") {
                        if let Ok(dlc_id) = v.trim().parse::<u32>() {
                            depot_dlc_app_ids.insert(depot_id, dlc_id);
                        }
                    }
                }
            }
            continue;
        }

        if in_user_config {
            if let Some((k, v)) = parse_kv_line(trimmed) {
                if k.eq_ignore_ascii_case("betakey") && !v.trim().is_empty() {
                    branch = v.trim().to_string();
                } else if k.eq_ignore_ascii_case("DisabledDLC") {
                    for part in v.split(',') {
                        if let Ok(dlc_id) = part.trim().parse::<u32>() {
                            disabled_dlc_set.insert(dlc_id);
                        }
                    }
                }
            }
            continue;
        }

        if brace_depth == 1 {
            if let Some((k, v)) = parse_kv_line(trimmed) {
                match k {
                    "appid" => app_id = v.parse().unwrap_or(0),
                    "name" => name = v.to_string(),
                    "installdir" => install_dir = v.to_string(),
                    "buildid" => build_id = v.to_string(),
                    "SizeOnDisk" => size_on_disk = v.parse().unwrap_or(0),
                    "StateFlags" => state_flags = v.parse().unwrap_or(4),
                    "BytesStaged" | "StagingSize" => {
                        if v.parse::<u64>().unwrap_or(0) > 0 {
                            has_steam_staged_update = true;
                        }
                    }
                    "SingleFileUpdateMode" => {
                        if v.trim() == "1" {
                            has_steam_staged_update = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let full_install_path = library_path
        .join("steamapps")
        .join("common")
        .join(&install_dir);

    let has_pending_wal = check_dir_for_wal(&full_install_path);
    let drive_free_bytes = match disks {
        Some(d) => free_space_for_path_with_disks(&full_install_path, d),
        None => free_space_for_path(&full_install_path),
    };
    let mut disabled_dlcs: Vec<u32> = disabled_dlc_set.into_iter().collect();
    disabled_dlcs.sort_unstable();

    Ok(InstalledGame {
        app_id,
        name,
        install_dir,
        full_install_path: full_install_path.to_string_lossy().to_string(),
        library_path: library_path.to_string_lossy().to_string(),
        acf_path: acf_path.to_string_lossy().to_string(),
        build_id,
        size_on_disk,
        installed_depots,
        has_pending_wal,
        state_flags,
        branch,
        drive_free_bytes,
        disabled_dlcs,
        depot_dlc_app_ids,
        has_steam_staged_update,
    })
}

/// Loads a single `InstalledGame` directly from an explicit `appmanifest_<appid>.acf` file path.
pub fn load_game_from_acf_path(acf_path: &Path) -> Result<InstalledGame> {
    if !acf_path.is_file() {
        anyhow::bail!("ACF manifest not found: {:?}", acf_path);
    }
    let steamapps_dir = acf_path
        .parent()
        .context("ACF manifest has no parent directory")?;
    let library_path = steamapps_dir
        .parent()
        .unwrap_or(steamapps_dir);
    parse_appmanifest(acf_path, library_path)
}

/// Persistent index of install directories that currently hold `.patchforge.wal` files,
/// enabling instant detection for any game even on huge file trees.
fn active_wals_index_path() -> Option<PathBuf> {
    Some(crate::config::app_data_dir().join("active_wals.json"))
}

fn load_active_wal_dirs() -> HashSet<String> {
    let Some(path) = active_wals_index_path() else {
        return HashSet::new();
    };
    let Ok(text) = fs::read_to_string(path) else {
        return HashSet::new();
    };
    let list: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
    list.into_iter()
        .filter(|dir| {
            let p = Path::new(dir);
            p.exists() && scan_dir_for_wal_bounded(p, 5, 1500)
        })
        .map(|dir| normalize_path_key(Path::new(&dir)))
        .collect()
}

pub fn set_active_wal_flag(install_dir: &Path, active: bool) {
    let Some(path) = active_wals_index_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut entries: Vec<String> = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();

    let key = normalize_path_key(install_dir);
    entries.retain(|e| normalize_path_key(Path::new(e)) != key);
    if active {
        entries.push(install_dir.to_string_lossy().to_string());
    }
    if let Ok(json) = serde_json::to_string_pretty(&entries) {
        let _ = fs::write(path, json);
    }
}

pub fn find_wal_files_bounded(root: &Path, max_depth: usize, max_entries: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut visited = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > max_entries {
                return found;
            }
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".patchforge.wal") {
                found.push(p);
                continue;
            }
            if depth < max_depth && entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push((p, depth + 1));
            }
        }
    }
    found
}

fn scan_dir_for_wal_bounded(root: &Path, max_depth: usize, max_entries: usize) -> bool {
    !find_wal_files_bounded(root, max_depth, max_entries).is_empty()
}

fn check_dir_for_wal(install_dir: &Path) -> bool {
    if !install_dir.exists() {
        return false;
    }
    // Fast-path check for UE5 Paks + general bounded tree scan for all Steam games
    let paks = install_dir.join("ShooterGame").join("Content").join("Paks");
    if paks.exists() && scan_dir_for_wal_bounded(&paks, 1, 500) {
        return true;
    }
    scan_dir_for_wal_bounded(install_dir, 4, 2500)
}

fn clean_steam_residuals(acf_path: &Path) -> usize {
    let mut removed = 0usize;
    if let (Some(steamapps_dir), Some(fname)) = (
        acf_path.parent(),
        acf_path.file_name().and_then(|s| s.to_str()),
    ) {
        if let Some(app_id_str) = fname
            .strip_prefix("appmanifest_")
            .and_then(|s| s.strip_suffix(".acf"))
        {
            let dl_dir = steamapps_dir.join("downloading");
            let dl_app = dl_dir.join(app_id_str);
            if dl_app.exists() && fs::remove_dir_all(&dl_app).is_ok() {
                removed += 1;
            }
            let temp_app = steamapps_dir.join("temp").join(app_id_str);
            if temp_app.exists() && fs::remove_dir_all(&temp_app).is_ok() {
                removed += 1;
            }
            if let Ok(entries) = fs::read_dir(&dl_dir) {
                let prefix = format!("state_{}_", app_id_str);
                for e in entries.flatten() {
                    if e.file_name().to_string_lossy().starts_with(&prefix)
                        && fs::remove_file(e.path()).is_ok()
                    {
                        removed += 1;
                    }
                }
            }
        }
    }
    removed
}

fn rewrite_acf(
    acf_path: &Path,
    new_build_id: Option<&str>,
    updated_depots: Option<&HashMap<u32, (String, u64)>>,
    new_size_on_disk: Option<u64>,
) -> Result<usize> {
    if is_steam_running() {
        anyhow::bail!("Close Steam completely (System Tray -> Exit Steam) first.");
    }
    check_acf_writable(acf_path)?;

    let backup = acf_path.with_extension("acf.patchforge.bak");
    fs::copy(acf_path, &backup)?;

    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let text = fs::read_to_string(acf_path)?;
    let mut out = Vec::new();
    let mut in_installed_depots = false;
    let mut skip_staged_depots = false;
    let mut skip_depth = 0i32;
    let mut current_depot: Option<u32> = None;
    let mut brace_depth = 0i32;
    let mut depots_depth = 0i32;
    let mut seen_depots: HashSet<u32> = HashSet::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if skip_staged_depots {
            if trimmed == "{" {
                brace_depth += 1;
            } else if trimmed == "}" {
                brace_depth -= 1;
                if brace_depth == skip_depth {
                    skip_staged_depots = false;
                }
            }
            continue;
        }
        if trimmed == "\"StagedDepots\"" {
            skip_staged_depots = true;
            skip_depth = brace_depth;
            continue;
        }
        if trimmed == "{" {
            brace_depth += 1;
            out.push(line.to_string());
            continue;
        }
        if trimmed == "}" {
            brace_depth -= 1;
            if in_installed_depots && brace_depth < depots_depth {
                // Append any newly installed depots that were absent from InstalledDepots
                if let Some(depots) = updated_depots {
                    let mut missing: Vec<u32> = depots
                        .keys()
                        .copied()
                        .filter(|id| !seen_depots.contains(id))
                        .collect();
                    missing.sort_unstable();
                    for depot_id in missing {
                        if let Some((manifest_id, size_bytes)) = depots.get(&depot_id) {
                            out.push(format!("\t\t\"{}\"", depot_id));
                            out.push("\t\t{".to_string());
                            out.push(format!("\t\t\t\"manifest\"\t\t\"{}\"", manifest_id));
                            out.push(format!("\t\t\t\"size\"\t\t\"{}\"", size_bytes));
                            out.push("\t\t}".to_string());
                        }
                    }
                }
                in_installed_depots = false;
            }
            if current_depot.is_some() && brace_depth == depots_depth {
                current_depot = None;
            }
            out.push(line.to_string());
            continue;
        }

        if trimmed == "\"InstalledDepots\"" {
            in_installed_depots = true;
            depots_depth = brace_depth + 1;
            out.push(line.to_string());
            continue;
        }

        if in_installed_depots {
            if current_depot.is_none() && trimmed.starts_with('"') && trimmed.ends_with('"') {
                if let Ok(id) = trimmed.trim_matches('"').parse::<u32>() {
                    current_depot = Some(id);
                    seen_depots.insert(id);
                }
                out.push(line.to_string());
                continue;
            } else if let Some(depot_id) = current_depot {
                if let Some((k, _)) = parse_kv_line(trimmed) {
                    let indent = &line[..line.len() - line.trim_start().len()];
                    if k == "manifest" {
                        if let Some((new_m, _)) = updated_depots.and_then(|m| m.get(&depot_id)) {
                            out.push(format!("{}\"manifest\"\t\t\"{}\"", indent, new_m));
                            continue;
                        }
                    } else if k == "size" {
                        if let Some((_, new_sz)) = updated_depots.and_then(|m| m.get(&depot_id)) {
                            if *new_sz > 0 {
                                out.push(format!("{}\"size\"\t\t\"{}\"", indent, new_sz));
                                continue;
                            }
                        }
                    }
                }
            }
            out.push(line.to_string());
            continue;
        }

        if brace_depth == 1 {
            if let Some((k, _)) = parse_kv_line(trimmed) {
                let indent = &line[..line.len() - line.trim_start().len()];
                match k {
                    "StateFlags" => {
                        out.push(format!("{}\"StateFlags\"\t\t\"4\"", indent));
                        continue;
                    }
                    "buildid" => {
                        if let Some(b) = new_build_id {
                            out.push(format!("{}\"buildid\"\t\t\"{}\"", indent, b));
                            continue;
                        }
                    }
                    "LastUpdated" => {
                        if new_build_id.is_some() && now_unix > 0 {
                            out.push(format!("{}\"LastUpdated\"\t\t\"{}\"", indent, now_unix));
                            continue;
                        }
                    }
                    "SizeOnDisk" => {
                        if let Some(sz) = new_size_on_disk {
                            out.push(format!("{}\"SizeOnDisk\"\t\t\"{}\"", indent, sz));
                            continue;
                        }
                    }
                    "TargetBuildID"
                    | "BytesToDownload"
                    | "BytesDownloaded"
                    | "BytesToStage"
                    | "BytesStaged"
                    | "StagingSize"
                    | "ScheduledAutoUpdate"
                    | "SingleFileUpdateMode"
                    | "UpdateResult" => {
                        out.push(format!("{}\"{}\"\t\t\"0\"", indent, k));
                        continue;
                    }
                    _ => {}
                }
            }
        }
        out.push(line.to_string());
    }

    let tmp = acf_path.with_extension("acf.tmp");
    if let Err(e) = fs::write(&tmp, out.join("\n") + "\n") {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("Failed writing {:?}", tmp));
    }
    if let Err(e) = rename_with_retry(&tmp, acf_path) {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("Failed replacing {:?}", acf_path));
    }
    Ok(clean_steam_residuals(acf_path))
}

/// Safely updates `appmanifest_<appid>.acf` and clears Steam's queued update residuals.
pub fn update_appmanifest_acf(
    acf_path: &Path,
    new_build_id: &str,
    updated_depots: &HashMap<u32, (String, u64)>,
    new_size_on_disk: u64,
) -> Result<()> {
    rewrite_acf(
        acf_path,
        Some(new_build_id),
        Some(updated_depots),
        Some(new_size_on_disk),
    )?;
    Ok(())
}

/// Manually clears Steam's stuck update queue, StagedDepots, and residual staging files.
pub fn clear_steam_queue_only(acf_path: &Path) -> Result<usize> {
    rewrite_acf(acf_path, None, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_beta_branch_and_state_flags_and_rewrites_acf_safely() {
        let dir = tempdir().unwrap();
        let lib = dir.path();
        let steamapps = lib.join("steamapps");
        fs::create_dir_all(steamapps.join("downloading").join("2399830")).unwrap();
        fs::write(steamapps.join("downloading").join("state_2399830_1.patch"), b"tmp").unwrap();

        let acf_path = steamapps.join("appmanifest_2399830.acf");
        let sample_acf = r#""AppState"
{
	"appid"		"2399830"
	"Universe"		"1"
	"name"		"ARK: Survival Ascended"
	"StateFlags"		"6"
	"installdir"		"ARK Survival Ascended"
	"LastUpdated"		"1700000000"
	"SizeOnDisk"		"180000000000"
	"StagingFolder"		"2"
	"buildid"		"100001"
	"BytesToDownload"		"500000"
	"InstalledDepots"
	{
		"2399831"
		{
			"manifest"		"1111111111"
			"size"		"170000000000"
		}
	}
	"StagedDepots"
	{
		"2399831"
		{
			"manifest"		"2222222222"
		}
	}
	"UserConfig"
	{
		"language"		"english"
		"betakey"		"preaquatica"
	}
}"#;
        fs::write(&acf_path, sample_acf).unwrap();

        let parsed = parse_appmanifest(&acf_path, lib).unwrap();
        assert_eq!(parsed.app_id, 2399830);
        assert_eq!(parsed.state_flags, 6);
        assert_eq!(parsed.branch, "preaquatica");
        assert_eq!(parsed.installed_depots.get(&2399831).unwrap(), "1111111111");

        if !is_steam_running() {
            let mut updated = HashMap::new();
            updated.insert(2399831u32, ("9999999999".to_string(), 181000000000u64));
            updated.insert(2399832u32, ("8888888888".to_string(), 1000000u64));
            update_appmanifest_acf(&acf_path, "100002", &updated, 181001000000).unwrap();

            let reparsed = parse_appmanifest(&acf_path, lib).unwrap();
            assert_eq!(reparsed.build_id, "100002");
            assert_eq!(reparsed.state_flags, 4);
            assert_eq!(reparsed.installed_depots.get(&2399831).unwrap(), "9999999999");
            assert_eq!(reparsed.installed_depots.get(&2399832).unwrap(), "8888888888");
            let updated_text = fs::read_to_string(&acf_path).unwrap();
            assert!(!updated_text.contains("StagedDepots"));
            assert!(updated_text.contains("\"StagingFolder\"\t\t\"2\""));
        }
    }

    #[test]
    fn check_acf_writable_flags_readonly_manifest() {
        let dir = tempdir().unwrap();
        let acf = dir.path().join("appmanifest_2399830.acf");
        fs::write(&acf, "test").unwrap();
        assert!(check_acf_writable(&acf).is_ok());

        let mut perms = fs::metadata(&acf).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&acf, perms).unwrap();

        let err = check_acf_writable(&acf).unwrap_err().to_string();
        assert!(err.to_ascii_lowercase().contains("read-only"));

        let mut reset = fs::metadata(&acf).unwrap().permissions();
        reset.set_readonly(false);
        fs::set_permissions(&acf, reset).unwrap();
    }

    #[test]
    fn parses_disabled_dlcs_and_depot_dlc_app_ids() {
        let dir = tempdir().unwrap();
        let lib = dir.path();
        let steamapps = lib.join("steamapps");
        fs::create_dir_all(&steamapps).unwrap();
        let acf_path = steamapps.join("appmanifest_2399830.acf");
        let acf = r#""AppState"
{
	"appid"		"2399830"
	"name"		"ARK: Survival Ascended"
	"installdir"		"ARK Survival Ascended"
	"buildid"		"27347080"
	"InstalledDepots"
	{
		"2399831"
		{
			"manifest"		"111"
		}
		"3349320"
		{
			"manifest"		"222"
			"dlcappid"		"3349320"
		}
	}
	"UserConfig"
	{
		"language"		"english"
		"DisabledDLC"		"2849450, 3349320"
	}
}"#;
        fs::write(&acf_path, acf).unwrap();
        let parsed = parse_appmanifest(&acf_path, lib).unwrap();
        assert_eq!(parsed.depot_dlc_app_ids.get(&3349320), Some(&3349320));
        assert_eq!(parsed.disabled_dlcs, vec![2849450, 3349320]);
        assert!(!parsed.has_steam_staged_update);
    }

    #[test]
    fn detects_steam_staged_update_and_resets_single_file_update_mode() {
        let dir = tempdir().unwrap();
        let lib = dir.path();
        let steamapps = lib.join("steamapps");
        fs::create_dir_all(&steamapps).unwrap();
        let acf_path = steamapps.join("appmanifest_2399830.acf");
        let acf = r#""AppState"
{
	"appid"		"2399830"
	"name"		"ARK: Survival Ascended"
	"StateFlags"		"1206"
	"installdir"		"ARK Survival Ascended"
	"buildid"		"27485696"
	"StagingSize"		"232285654098"
	"BytesStaged"		"78216565395"
	"SingleFileUpdateMode"		"1"
	"InstalledDepots"
	{
		"2399831"
		{
			"manifest"		"2287735274231775698"
		}
	}
	"StagedDepots"
	{
		"2399831"
		{
			"manifest"		"2424248935134205369"
		}
	}
}"#;
        fs::write(&acf_path, acf).unwrap();
        let parsed = parse_appmanifest(&acf_path, lib).unwrap();
        assert!(parsed.has_steam_staged_update);
        assert_eq!(parsed.state_flags, 1206);

        if !is_steam_running() {
            clear_steam_queue_only(&acf_path).unwrap();
            let reparsed = parse_appmanifest(&acf_path, lib).unwrap();
            assert!(!reparsed.has_steam_staged_update);
            assert_eq!(reparsed.state_flags, 4);
            let text = fs::read_to_string(&acf_path).unwrap();
            assert!(text.contains("\"SingleFileUpdateMode\"\t\t\"0\""));
            assert!(!text.contains("StagedDepots"));
        }
    }
}
