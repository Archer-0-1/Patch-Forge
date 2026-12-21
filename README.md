# PatchForge for Steam — Crash-Safe In-Place Steam Patcher

[![Latest Release](https://img.shields.io/github/v/release/Archer-0-1/Patch-Forge?label=Latest%20Release&color=10b981)](https://github.com/Archer-0-1/Patch-Forge/releases/latest)
[![Total Downloads](https://img.shields.io/github/downloads/Archer-0-1/Patch-Forge/total?label=Downloads&color=0ea5e9)](https://github.com/Archer-0-1/Patch-Forge/releases)
[![CI](https://github.com/Archer-0-1/Patch-Forge/actions/workflows/ci.yml/badge.svg)](https://github.com/Archer-0-1/Patch-Forge/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-zinc.svg)](LICENSE)

**PatchForge for Steam** updates massive Unreal Engine 5 Steam games like *ARK: Survival Ascended* (`AppID 2399830`) **in-place**, eliminating Steam's 2× staging copy requirement (e.g., ~188–278 GB of temporary SSD copying just to apply a small patch). In real-world ASA updates, **Safe WAL Mode** runs roughly **2–3× faster** than Steam's 2× staging copy, and **Turbo Mode** reaches **10–20× faster** on NVMe SSDs.

> **Download:** **[Get PatchForge for Steam (Windows & Linux Desktop + Headless CLI)](https://github.com/Archer-0-1/Patch-Forge/releases/latest)**
>
> **Enjoying faster updates?** Please leave a **Star** on this repository — real community adoption helps us qualify for free **[SignPath Foundation](https://signpath.org/)** open-source code signing so Windows SmartScreen stops warning on first launch.
>
> *Independent, unofficial open-source utility — PatchForge for Steam is not affiliated with, endorsed by, or sponsored by Valve Corporation or Steam.*

![PatchForge for Steam Pre-Flight Dry Run](docs/screenshot-patcher.png)

---

## Why PatchForge?

| Feature | Steam Updater | PatchForge |
|---|---|---|
| Real-world UE5 update speed | Baseline (1×) | **~2–3× faster** (Safe WAL) · **~10–20× faster** (Turbo) |
| Staging disk overhead for a UE5 patch | ~180–278 GB duplicate copy | **~550 MB–4.5 GB** (diff + 32 MB WAL window) |
| NVMe chunk move pattern | Uncoalesced per-chunk staging | **Extent coalescing** (adjacent shifts merged into sequential runs) |
| Overlapping chunk cycles | Temp staging files | **RAM scratchpool** (512 MB – 16 GB) + streamed disk fallback |
| Power-loss / crash safety | Re-validates / re-stages | **Double-buffered WAL (`PFORGE02`)** with SHA-1 window verification |
| Steam account credentials | Steam client session | **QR Mobile Guard login** (or CLI `--credentials`), **Windows DPAPI** / **Linux Secret Service** (`0600` fallback) |

---

## Key Capabilities

1. **Extent Coalescing & Topological Move Scheduler:** Groups thousands of 1 MB Steam manifest chunks with matching displacement into contiguous sequential I/O extents and breaks dependency cycles in RAM.
2. **Double-Buffered Crash-Safe WAL (`PFORGE02`):** Alternates active 32 MB redo windows across `.wal.win.0` / `.wal.win.1` with SHA-1 verification and build-fingerprint guards so interrupted patches resume cleanly without corrupting files.
3. **Multi-Drive Steam, Beta & DLC Discovery:** Automatically scans Windows Registry (`HKCU` & `HKLM`), Linux Steam roots (native, Flatpak, Snap, Debian, SteamOS / Steam Deck), `libraryfolders.vdf`, beta branches, Steam `DisabledDLC` settings, and user-added custom Steam library folders.
4. **Pre-Flight Safety Guards & Missing File Repair:** Blocks patching if Steam or any native/Proton/Wine process inside the game folder is running, validates target files upfront before touching bytes, preserves Linux executable bits (`+x`) and safe symlinks, skips disabled absent DLC depots, downloads missing `.pak`/`.ucas` files cleanly from Steam CDN, and cleans Steam's queued staging residuals (`appmanifest_*.acf` + `downloading/`).
5. **Self-Contained Sidecar:** Bundles a single-file self-contained `SteamSidecar` (`.NET 8` + `SteamKit2 3.5.0`) so end users do **not** need the .NET runtime installed.
6. **Built-in Engine Self-Test:** Run a 32–128 MB synthetic UE5 crash-recovery benchmark on a temporary dummy file right inside the app before ever touching your game.

---

## End-User Installation (Windows 10/11 x64)

1. Download the latest **`PatchForge_<version>_x64-setup.exe`** (or portable `.zip`) from [GitHub Releases](https://github.com/Archer-0-1/Patch-Forge/releases/latest).
2. Run the installer (per-user install, no admin required; automatically ensures WebView2 runtime is present).
3. Launch **PatchForge**, click **Steam QR Login**, scan with Steam Mobile Guard, and run **Pre-Flight Dry Run** on your game.
4. Close Steam completely (System Tray → Exit Steam) and click **Apply In-Place Patch**.

---

## End-User Installation (Linux x64 & SteamOS / Steam Deck)

Built on `ubuntu-22.04` (`glibc 2.35`) for broad compatibility across Ubuntu 22.04+, Debian 12+, Fedora, Arch, Mint, Pop!_OS, and SteamOS / Steam Deck.

| Format | Best For | Auto-Update |
|---|---|---|
| **`.AppImage`** | Most Linux users & SteamOS / Steam Deck (single portable file) | Yes (in-app atomic swap) |
| **`.deb`** | Ubuntu, Debian, Linux Mint, Pop!_OS | Update via `.deb` / Releases |
| **`.rpm`** | Fedora, openSUSE, RHEL-family | Update via `.rpm` / Releases |
| **Portable `.tar.gz`** | Custom folder installs (includes GUI + `patchforge-cli` + `SteamSidecar`) | Yes (in-app swap) |
| **CLI `.tar.gz`** | Headless servers / SSH / terminal-only (zero GTK/WebKit deps) | Yes (`self-update --apply`) |

```bash
# AppImage quick start
chmod +x PatchForge_*_amd64.AppImage
./PatchForge_*_amd64.AppImage

# Debian / Ubuntu
sudo apt install ./PatchForge_*_amd64.deb

# Fedora / RPM
sudo dnf install ./PatchForge-*.x86_64.rpm
```

On Linux desktop sessions with `secret-tool` (GNOME Keyring / KWallet), your Steam refresh token is stored in your FreeDesktop Secret Service keyring. On headless systems without a keyring, PatchForge falls back to a private `0600` file inside a `0700` directory (`~/.local/share/PatchForge/session.json`).

---

## Command-Line Interface (`patchforge-cli`, Windows & Linux)

`patchforge-cli` is a standalone, zero-GUI console binary sharing the exact same Rust engine, settings, cache, and Steam session as the desktop app.

- **Automatic `PATH` setup:** Windows `setup.exe` and Linux `.deb`/`.rpm` packages install `patchforge-cli` onto `PATH` automatically (removed cleanly on uninstall).
- **Portable / Steam Deck / standalone CLI:** Run `patchforge-cli install-path` once (adds User `PATH` on Windows, or creates `~/.local/bin/patchforge-cli` symlink with no `sudo` on Linux / SteamOS). Run `patchforge-cli uninstall-path` to remove it.

```bash
# 1. Check status (add --json for scripting)
patchforge-cli status

# 2. Sign in with terminal QR code (default)
patchforge-cli login
#    Or headless username/password + Steam Guard prompt (stdin only, no echo)
patchforge-cli login --credentials

# 3. List discovered Steam games (native, Flatpak, Snap, Proton, custom drives)
patchforge-cli list

# 4. Pre-flight dry run (no files modified)
patchforge-cli dry-run 2399830

# 5. Exit Steam completely, then apply patch in Safe WAL mode
patchforge-cli patch 2399830
#    Non-interactive / Turbo mode / full SHA-1 verification
patchforge-cli patch 2399830 --yes --turbo --full-verify

# Other helpful commands
patchforge-cli self-test --size-mb 32
patchforge-cli clear-queue 2399830
patchforge-cli settings show
patchforge-cli settings add-library /mnt/games/SteamLibrary
patchforge-cli diagnostics --stdout
patchforge-cli self-update --check
```

Pass `--sidecar <PATH>` (or set `PATCHFORGE_SIDECAR`) if `SteamSidecar` is stored separately from `patchforge-cli`. Pass `--json` to `status`, `list`, `dry-run`, `patch`, `self-test`, `settings show`, or `self-update` for machine-readable output.

### Environment Variables & Custom Setups

| Variable | Purpose |
|---|---|
| `PATCHFORGE_DATA_DIR` | Override config, logs, WAL index, and `session.json` folder (portable / multi-user setups) |
| `PATCHFORGE_CACHE_DIR` | Override diff chunk cache location (takes priority over `settings.json`) |
| `PATCHFORGE_STEAM_ROOT` | Override/prepend custom Steam root(s) (`:`-separated on Linux, `;`-separated on Windows) |
| `PATCHFORGE_SIDECAR` | Explicit path to `SteamSidecar` / `SteamSidecar.exe` |
| `PATCHFORGE_TOKEN_STORAGE` | Linux auth backend: `auto` (default), `secret_service`, or `file` (forces `0600` file on minimal WMs/SSH) |
| `WEBKIT_DISABLE_DMABUF_RENDERER=1` | Optional Linux GUI workaround on NVIDIA Wayland systems if the window renders blank |

CLI also accepts `--acf <PATH>`, `--branch <NAME>`, `--cdn-threads <4..64>`, and `--io-window-mb <8..256>` for non-standard Steam libraries, beta branches, HDDs, or low-RAM/gigabit setups.

---

## Building From Source (Windows)

### Prerequisites
- **Rust** (`rustup` / `cargo`): https://rustup.rs/
- **Node.js 20+**: https://nodejs.org/
- **.NET 8 SDK** (to build `steam-sidecar`): https://dotnet.microsoft.com/download/dotnet/8.0
- **Visual Studio Build Tools (Desktop development with C++)**

### One-Command Release Build
```powershell
.\scripts\build-release.ps1
```
This publishes the self-contained `SteamSidecar`, runs `cargo test --workspace`, builds `patchforge-cli.exe`, builds the Vite frontend, and bundles `target/release/bundle/nsis/PatchForge_<version>_x64-setup.exe`.

### Building From Source (Linux)
```bash
sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev \
  libssl-dev libayatana-appindicator3-dev librsvg2-dev patchelf rpm
./scripts/build-linux.sh
```

### Manual Steps
```powershell
# 1. Build self-contained SteamSidecar
dotnet publish .\steam-sidecar\SteamSidecar.csproj -c Release -r win-x64 -o .\steam-sidecar\publish-out-win
Copy-Item .\steam-sidecar\publish-out-win\SteamSidecar.exe .\src-tauri\binaries\SteamSidecar-x86_64-pc-windows-msvc.exe -Force

# 2. Build & stage headless patchforge-cli.exe (required by Tauri externalBin)
cargo build --release -p patchforge-cli
Copy-Item .\target\release\patchforge-cli.exe .\src-tauri\binaries\patchforge-cli-x86_64-pc-windows-msvc.exe -Force

# 3. Run Rust workspace unit & crash-recovery tests
cargo test --workspace -- --nocapture

# 4. Install frontend packages & run dev / build
npm install
npm run tauri dev     # development
npm run tauri build   # release exe + NSIS installer
```

---

## Safety Notes
- Always exit **Steam** and close the target game before clicking **Apply In-Place Patch**.
- **Safe WAL Mode (default)** preserves crash recovery via `.patchforge.wal` at the cost of a small 32 MB redo-window write per chunk window.
- **Turbo Mode** disables the WAL journal for maximum NVMe speed; only use it when power and system stability are assured.
- If a game directory is modified by non-Steam tools (e.g., manual binary edits or a broken half-written update), PatchForge aborts before touching any file and recommends **Steam → Verify integrity of game files**.
- Disabled optional DLC depots (e.g., unchecked ARK expansion maps) that are not present on disk are skipped automatically; missing expected files without a pending `.wal` fall back to clean CDN repair downloads.

---

## Troubleshooting & Bug Reports

If you run into an error or unexpected behavior:
1. Click **Save Debug Log** on the error banner (or in the bottom **Activity** bar).
2. PatchForge saves a privacy-redacted report (`%LOCALAPPDATA%\PatchForge\diagnostics\PatchForge-Diagnostics-<timestamp>.txt` on Windows, `~/.local/share/PatchForge/diagnostics/` on Linux, or run `patchforge-cli diagnostics`) with OS usernames, Steam account names, and `LastOwner` SteamID64 automatically scrubbed.
3. Click **Report Issue** in PatchForge (or open a [Bug Report on GitHub](https://github.com/Archer-0-1/Patch-Forge/issues/new?template=bug_report.yml)) and drag-and-drop that `.txt` file along with a screenshot.

---

## FAQ (SmartScreen, Security & Anti-Cheat)

- **Why does Windows SmartScreen warn on first launch?**  
  PatchForge is an independent free open-source app without a paid EV code-signing certificate. Every release binary on GitHub is built directly by public GitHub Actions CI from the open source code and ships with `SHA256SUMS.txt`. You can also build it yourself with `.\scripts\build-release.ps1`.
- **Is Steam QR login safe?**  
  Yes. In the GUI and default CLI login, PatchForge never asks for or sees your Steam password — it uses official Steam Mobile Guard QR authentication via `SteamKit2` (the optional CLI `--credentials` flag passes your input directly to Steam over stdin without storing the password). Refresh tokens are stored locally using Windows DPAPI (`CryptProtectData`) on Windows, or FreeDesktop Secret Service (`secret-tool`, falling back to a `0600` private file inside a `0700` directory on headless systems) on Linux. Nothing is transmitted to any third-party server.
- **Can this trigger VAC or BattlEye bans?**  
  No. PatchForge refuses to run if Steam or the game executable is running, never injects into Steam or any game process, and only writes Valve's official SHA-1-verified depot chunks before updating `appmanifest_*.acf`.

---

## Automated GitHub Releases

Every version tag matching `v*` triggers `.github/workflows/release.yml` across `windows-latest` and `ubuntu-22.04` to publish Windows (`setup.exe`, portable `.zip`, standalone CLI `.zip`), Linux (`.AppImage`, `.deb`, `.rpm`, portable `.tar.gz`, standalone CLI `.tar.gz`), and a unified `SHA256SUMS.txt` to [Releases](https://github.com/Archer-0-1/Patch-Forge/releases).

To bump versions, run tests, tag, and publish a new release automatically:
```powershell
.\scripts\cut-release.ps1 -Version 1.1.0
```
You can also re-run or publish a release manually from the **Actions → Release PatchForge for Steam** tab on GitHub.

---

## Community, Contributing & Security

- **Questions & game compatibility reports:** [GitHub Discussions](https://github.com/Archer-0-1/Patch-Forge/discussions)
- **Bug reports (with redacted `Save Debug Log`):** [Bug Report Form](https://github.com/Archer-0-1/Patch-Forge/issues/new?template=bug_report.yml)
- **Contributing guide:** [CONTRIBUTING.md](CONTRIBUTING.md)
- **Security policy & vulnerability reporting:** [SECURITY.md](SECURITY.md)

---

## License
MIT — see [LICENSE](LICENSE).
