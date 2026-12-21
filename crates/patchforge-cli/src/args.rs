use crate::path_install::PathScope;
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "patchforge-cli",
    version,
    about = "PatchForge for Steam — crash-safe, high-speed in-place Steam game patcher (CLI)",
    after_help = "Examples:\n  patchforge-cli login\n  patchforge-cli login --credentials\n  patchforge-cli list\n  patchforge-cli dry-run 2399830\n  patchforge-cli patch 2399830\n  patchforge-cli patch 2399830 --yes --turbo\n  patchforge-cli self-test --size-mb 32"
)]
pub struct Cli {
    /// Explicit path to SteamSidecar binary (overrides auto-discovery and PATCHFORGE_SIDECAR)
    #[arg(long, global = true, value_name = "PATH")]
    pub sidecar: Option<PathBuf>,

    /// Disable ANSI colours in terminal output
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Emit verbose diagnostic status lines
    #[arg(short, long, global = true)]
    pub verbose: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show system info, Steam status, sidecar readiness, auth storage, and cache stats
    Status {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Sign in to Steam (terminal QR by default, or --credentials for headless SSH)
    Login {
        /// Sign in with Steam username/password + Steam Guard code instead of QR
        #[arg(long)]
        credentials: bool,

        /// Pre-fill Steam username when using --credentials
        #[arg(long, value_name = "USER")]
        username: Option<String>,

        /// Use plain ASCII characters (## / spaces) instead of Unicode half-blocks for QR
        #[arg(long)]
        ascii_qr: bool,
    },

    /// Sign out and remove the saved Steam session token (and Linux keyring entry)
    Logout,

    /// List installed Steam games across all discovered libraries
    List {
        /// Additional Steam library folder(s) to scan
        #[arg(long = "library", value_name = "PATH")]
        libraries: Vec<PathBuf>,

        /// Filter games by name, folder, or AppID substring
        #[arg(long, value_name = "QUERY")]
        filter: Option<String>,

        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Fetch latest Steam manifests and display in-place disk savings without modifying game files
    DryRun {
        /// Steam AppID or game name substring
        game: String,

        /// Additional Steam library folder(s) to scan
        #[arg(long = "library", value_name = "PATH")]
        libraries: Vec<PathBuf>,

        /// Explicit path to appmanifest_<appid>.acf (bypasses library discovery)
        #[arg(long, value_name = "PATH")]
        acf: Option<PathBuf>,

        /// Override Steam beta branch (default: branch recorded in appmanifest_*.acf)
        #[arg(long, value_name = "NAME")]
        branch: Option<String>,

        /// Override RAM cycle-breaking pool budget in MB (512..32768)
        #[arg(long, value_name = "MB")]
        ram_budget: Option<u64>,

        /// Print every changed file instead of only the top 15 largest
        #[arg(long)]
        all_files: bool,

        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Patch an installed Steam game in-place (defaults to crash-safe WAL mode)
    Patch {
        /// Steam AppID or game name substring
        game: String,

        /// Run pre-flight dry run only without downloading or writing game files
        #[arg(long)]
        dry_run: bool,

        /// Skip interactive confirmation prompt (also required for non-TTY scripting)
        #[arg(short, long)]
        yes: bool,

        /// Turbo Mode: disables WAL journal, uses 128 MB I/O window & 32x CDN threads
        #[arg(long)]
        turbo: bool,

        /// Verify every chunk SHA-1 after patching (slower, maximum assurance)
        #[arg(long)]
        full_verify: bool,

        /// Override RAM cycle-breaking pool budget in MB (512..32768)
        #[arg(long, value_name = "MB")]
        ram_budget: Option<u64>,

        /// Override temporary chunk cache directory for this run
        #[arg(long, value_name = "PATH")]
        cache_dir: Option<PathBuf>,

        /// Additional Steam library folder(s) to scan
        #[arg(long = "library", value_name = "PATH")]
        libraries: Vec<PathBuf>,

        /// Explicit path to appmanifest_<appid>.acf (bypasses library discovery)
        #[arg(long, value_name = "PATH")]
        acf: Option<PathBuf>,

        /// Override Steam beta branch (default: branch recorded in appmanifest_*.acf)
        #[arg(long, value_name = "NAME")]
        branch: Option<String>,

        /// Override parallel CDN chunk download threads (4..64)
        #[arg(long, value_name = "N")]
        cdn_threads: Option<u32>,

        /// Override I/O & WAL redo-window size in MB (8..256)
        #[arg(long, value_name = "MB")]
        io_window_mb: Option<u64>,

        /// Reuse the plan_bundle.json produced by a prior dry-run instead of re-fetching manifests
        #[arg(long)]
        use_cached_plan: bool,

        /// Emit newline-delimited JSON progress events
        #[arg(long)]
        json: bool,
    },

    /// Clear Steam's stuck update queue, StagedDepots, and downloading residuals for a game
    ClearQueue {
        /// Steam AppID or game name substring
        game: String,

        /// Additional Steam library folder(s) to scan
        #[arg(long = "library", value_name = "PATH")]
        libraries: Vec<PathBuf>,

        /// Explicit path to appmanifest_<appid>.acf (bypasses library discovery)
        #[arg(long, value_name = "PATH")]
        acf: Option<PathBuf>,
    },

    /// Run synthetic crash-recovery benchmark on a temp file (zero risk to games)
    SelfTest {
        /// Synthetic file size in MB (8..256)
        #[arg(long, default_value_t = 32, value_name = "MB")]
        size_mb: usize,

        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// View or modify shared PatchForge settings (synced with the desktop app)
    Settings {
        #[command(subcommand)]
        action: SettingsAction,
    },

    /// Export a privacy-redacted diagnostic report
    Diagnostics {
        /// Optional Steam AppID or game name to inspect in the report
        #[arg(long, value_name = "GAME")]
        app: Option<String>,

        /// Print report directly to stdout instead of writing a file
        #[arg(long)]
        stdout: bool,
    },

    /// Check GitHub Releases for updates (and apply in-place on portable / AppImage installs)
    SelfUpdate {
        /// Check only without downloading or applying
        #[arg(long, conflicts_with = "apply")]
        check: bool,

        /// Download, SHA-256 verify, and apply the update if supported for this install type
        #[arg(long, conflicts_with = "check")]
        apply: bool,

        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Add patchforge-cli to PATH (User PATH on Windows; ~/.local/bin symlink on Linux)
    InstallPath {
        /// Target scope: user (no admin/sudo) or machine (system-wide)
        #[arg(long, value_enum, default_value_t = PathScope::User)]
        scope: PathScope,

        /// Suppress informational stdout messages
        #[arg(long)]
        quiet: bool,
    },

    /// Remove patchforge-cli from PATH (or remove symlink created by install-path)
    UninstallPath {
        /// Target scope: user or machine
        #[arg(long, value_enum, default_value_t = PathScope::User)]
        scope: PathScope,

        /// Suppress informational stdout messages
        #[arg(long)]
        quiet: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SettingsAction {
    /// Print current settings.json
    Show {
        #[arg(long)]
        json: bool,
    },
    /// Update one or more settings values
    Set(SettingsSetArgs),
    /// Add a custom Steam library folder
    AddLibrary { path: PathBuf },
    /// Remove a custom Steam library folder
    RemoveLibrary { path: String },
    /// Delete PatchForge's cached diff chunks (`app_*` folders)
    ClearCache,
}

#[derive(Debug, Args)]
pub struct SettingsSetArgs {
    /// Default RAM cycle-breaking pool budget in MB (512..32768)
    #[arg(long, value_name = "MB")]
    pub ram_budget: Option<u64>,

    /// Default full SHA-1 verification setting
    #[arg(long, value_name = "BOOL")]
    pub full_verify: Option<bool>,

    /// Default Turbo Mode setting
    #[arg(long, value_name = "BOOL")]
    pub fast_mode: Option<bool>,

    /// Custom diff chunk cache directory
    #[arg(long, value_name = "PATH", conflicts_with = "reset_cache_dir")]
    pub cache_dir: Option<PathBuf>,

    /// Reset diff chunk cache directory to OS default
    #[arg(long, conflicts_with = "cache_dir")]
    pub reset_cache_dir: bool,

    /// Default parallel CDN chunk download threads (4..64)
    #[arg(long, value_name = "N", conflicts_with = "reset_cdn_threads")]
    pub cdn_threads: Option<u32>,

    /// Reset CDN download threads to automatic (16 Safe / 32 Turbo)
    #[arg(long, conflicts_with = "cdn_threads")]
    pub reset_cdn_threads: bool,

    /// Default I/O & WAL window size in MB (8..256)
    #[arg(long, value_name = "MB", conflicts_with = "reset_io_window_mb")]
    pub io_window_mb: Option<u64>,

    /// Reset I/O & WAL window size to automatic (32 MB Safe / 128 MB Turbo)
    #[arg(long, conflicts_with = "io_window_mb")]
    pub reset_io_window_mb: bool,
}
