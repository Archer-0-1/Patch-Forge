# PatchForge for Steam — Crash-Safe In-Place Steam Patcher

[![Latest Release](https://img.shields.io/github/v/release/Archer-0-1/Patch-Forge?label=Latest%20Release&color=10b981)](https://github.com/Archer-0-1/Patch-Forge/releases/latest)
[![Total Downloads](https://img.shields.io/github/downloads/Archer-0-1/Patch-Forge/total?label=Downloads&color=0ea5e9)](https://github.com/Archer-0-1/Patch-Forge/releases)
[![CI](https://github.com/Archer-0-1/Patch-Forge/actions/workflows/ci.yml/badge.svg)](https://github.com/Archer-0-1/Patch-Forge/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-zinc.svg)](LICENSE)

**PatchForge for Steam** updates massive Unreal Engine 5 Steam games like *ARK: Survival Ascended* (`AppID 2399830`) **in-place**, eliminating Steam's 2× staging copy requirement (e.g., ~188–278 GB of temporary SSD copying just to apply a small patch). In real-world ASA updates, **Safe WAL Mode** runs roughly **2–3× faster** than Steam's 2× staging copy, and **Turbo Mode** reaches **10–20× faster** on NVMe SSDs.

> **Download:** **[Get PatchForge for Steam (Windows x64 Installer / Portable)](https://github.com/Archer-0-1/Patch-Forge/releases/latest)**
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
| Steam account credentials | Steam client session | **QR Mobile Guard login**, encrypted locally via **Windows DPAPI** |

---

## Key Capabilities

1. **Extent Coalescing & Topological Move Scheduler:** Groups thousands of 1 MB Steam manifest chunks with matching displacement into contiguous sequential I/O extents and breaks dependency cycles in RAM.
2. **Double-Buffered Crash-Safe WAL (`PFORGE02`):** Alternates active 32 MB redo windows across `.wal.win.0` / `.wal.win.1` with SHA-1 verification and build-fingerprint guards so interrupted patches resume cleanly without corrupting files.
3. **Multi-Drive Steam, Beta & DLC Discovery:** Automatically scans Windows Registry (`HKCU` & `HKLM`), `libraryfolders.vdf`, standard drive paths (`C:`–`Z:`), beta branches, Steam `DisabledDLC` settings, and user-added custom Steam library folders.
4. **Pre-Flight Safety Guards & Missing File Repair:** Blocks patching if Steam or any process inside the game folder is running, validates target files upfront before touching bytes, skips disabled absent DLC depots, downloads missing `.pak`/`.ucas` files cleanly from Steam CDN, and cleans Steam's queued staging residuals (`appmanifest_*.acf` + `downloading/`).
5. **Self-Contained Sidecar:** Bundles a single-file self-contained `SteamSidecar` (`.NET 8` + `SteamKit2 3.5.0`) so end users do **not** need the .NET runtime installed.
6. **Built-in Engine Self-Test:** Run a 32–128 MB synthetic UE5 crash-recovery benchmark on a temporary dummy file right inside the app before ever touching your game.

---

## End-User Installation (Windows 10/11 x64)

1. Download the latest **`PatchForge_<version>_x64-setup.exe`** (or portable `.zip`) from [GitHub Releases](https://github.com/Archer-0-1/Patch-Forge/releases/latest).
2. Run the installer (per-user install, no admin required; automatically ensures WebView2 runtime is present).
3. Launch **PatchForge**, click **Steam QR Login**, scan with Steam Mobile Guard, and run **Pre-Flight Dry Run** on your game.
4. Close Steam completely (System Tray → Exit Steam) and click **Apply In-Place Patch**.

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
This publishes the self-contained `SteamSidecar`, runs `cargo test`, builds the Vite frontend, and bundles `src-tauri/target/release/bundle/nsis/PatchForge_<version>_x64-setup.exe`.

### Manual Steps
```powershell
# 1. Build self-contained SteamSidecar
dotnet publish .\steam-sidecar\SteamSidecar.csproj -c Release -r win-x64 -o .\steam-sidecar\publish-out
Copy-Item .\steam-sidecar\publish-out\SteamSidecar.exe .\src-tauri\binaries\SteamSidecar-x86_64-pc-windows-msvc.exe -Force

# 2. Run Rust unit & crash-recovery tests
cargo test --manifest-path .\src-tauri\Cargo.toml -- --nocapture

# 3. Install frontend packages & run dev / build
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
2. PatchForge saves a privacy-redacted report (`%LOCALAPPDATA%\PatchForge\diagnostics\PatchForge-Diagnostics-<timestamp>.txt`) with Windows usernames, Steam account names, and `LastOwner` SteamID64 automatically scrubbed.
3. Click **Report Issue** in PatchForge (or open a [Bug Report on GitHub](https://github.com/Archer-0-1/Patch-Forge/issues/new?template=bug_report.yml)) and drag-and-drop that `.txt` file along with a screenshot.

---

## FAQ (SmartScreen, Security & Anti-Cheat)

- **Why does Windows SmartScreen warn on first launch?**  
  PatchForge is an independent free open-source app without a paid EV code-signing certificate. Every release binary on GitHub is built directly by public GitHub Actions CI from the open source code and ships with `SHA256SUMS.txt`. You can also build it yourself with `.\scripts\build-release.ps1`.
- **Is Steam QR login safe?**  
  PatchForge never asks for or sees your Steam password. It uses official Steam Mobile Guard QR authentication via `SteamKit2`, and encrypts the saved refresh token locally for your Windows user account via DPAPI (`CryptProtectData`). Nothing is transmitted to any third-party server.
- **Can this trigger VAC or BattlEye bans?**  
  No. PatchForge refuses to run if Steam or the game executable is running, never injects into Steam or any game process, and only writes Valve's official SHA-1-verified depot chunks before updating `appmanifest_*.acf`.

---

## Automated GitHub Releases

Every version tag matching `v*` triggers `.github/workflows/release.yml` on `windows-latest` to publish the NSIS setup installer, portable `.zip`, and `SHA256SUMS.txt` to [Releases](https://github.com/Archer-0-1/Patch-Forge/releases).

To bump versions, run tests, tag, and publish a new release automatically:
```powershell
.\scripts\cut-release.ps1 -Version 1.0.3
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
