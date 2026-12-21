# Contributing to PatchForge for Steam

Contributions, bug reports, game compatibility feedback, and pull requests are welcome.

## Ways to Help

- **Report bugs with redacted logs:** Click **Save Debug Log** in PatchForge and attach the generated `PatchForge-Diagnostics-*.txt` via the [Bug Report template](https://github.com/Archer-0-1/Patch-Forge/issues/new?template=bug_report.yml).
- **Share game test results:** Use [GitHub Discussions](https://github.com/Archer-0-1/Patch-Forge/discussions) to share which Unreal Engine 5 / Steam games worked well or ran into edge cases.
- **Submit code improvements:** Fork the repo, create a branch off `main`, and open a Pull Request.

## Development Setup

### Windows
1. Install **Rust** (`rustup`), **Node.js 20+**, **.NET 8 SDK**, and **Visual Studio C++ Build Tools**.
2. Publish the local `SteamSidecar` helper and stage `patchforge-cli` (both are required by Tauri `externalBin`):
   ```powershell
   dotnet publish .\steam-sidecar\SteamSidecar.csproj -c Release -r win-x64 -o .\steam-sidecar\publish-out-win
   Copy-Item .\steam-sidecar\publish-out-win\SteamSidecar.exe .\src-tauri\binaries\SteamSidecar-x86_64-pc-windows-msvc.exe -Force
   cargo build --release -p patchforge-cli
   Copy-Item .\target\release\patchforge-cli.exe .\src-tauri\binaries\patchforge-cli-x86_64-pc-windows-msvc.exe -Force
   ```
3. Run tests and frontend typecheck/build before opening a PR (or run `.\scripts\build-release.ps1`):
   ```powershell
   cargo test --workspace
   npm ci
   npm run build
   ```
4. Launch dev mode with `npm run tauri dev`.

### Linux
1. Install Tauri v2 system deps (Ubuntu/Debian example), plus **Rust**, **Node.js 20+**, and **.NET 8 SDK**:
   ```bash
   sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev \
     libssl-dev libayatana-appindicator3-dev librsvg2-dev patchelf rpm
   ```
2. Build sidecar, zero-GUI CLI, workspace tests, frontend, and `.deb`/`.rpm`/`.AppImage` bundles via:
   ```bash
   ./scripts/build-linux.sh
   ```

## Pull Request Guidelines

- Keep path traversal, Tar-Slip/link checks, URL allowlist (`validate_download_url`), and pre-flight safety checks intact.
- Write all source/config/Markdown files as UTF-8 without BOM (and keep shell scripts LF-only).
- Include unit tests in `crates/patchforge-core/src/` or `crates/patchforge-cli/src/` for engine, manifest, WAL, updater, or CLI changes.
