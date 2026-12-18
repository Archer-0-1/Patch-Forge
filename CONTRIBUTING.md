# Contributing to PatchForge for Steam

Contributions, bug reports, game compatibility feedback, and pull requests are welcome.

## Ways to Help

- **Report bugs with redacted logs:** Click **Save Debug Log** in PatchForge and attach the generated `PatchForge-Diagnostics-*.txt` via the [Bug Report template](https://github.com/Archer-0-1/Patch-Forge/issues/new?template=bug_report.yml).
- **Share game test results:** Use [GitHub Discussions](https://github.com/Archer-0-1/Patch-Forge/discussions) to share which Unreal Engine 5 / Steam games worked well or ran into edge cases.
- **Submit code improvements:** Fork the repo, create a branch off `main`, and open a Pull Request.

## Development Setup (Windows)

1. Install **Rust** (`rustup`), **Node.js 20+**, **.NET 8 SDK**, and **Visual Studio C++ Build Tools**.
2. Publish the local `SteamSidecar` helper:
   ```powershell
   dotnet publish .\steam-sidecar\SteamSidecar.csproj -c Release -r win-x64 -o .\steam-sidecar\publish-out
   Copy-Item .\steam-sidecar\publish-out\SteamSidecar.exe .\src-tauri\binaries\SteamSidecar-x86_64-pc-windows-msvc.exe -Force
   ```
3. Run tests and frontend typecheck/build before opening a PR:
   ```powershell
   cargo test --manifest-path .\src-tauri\Cargo.toml
   npm ci
   npm run build
   ```
4. Launch dev mode with `npm run tauri dev`.

## Pull Request Guidelines

- Keep path traversal, URL allowlist (`validate_release_url`), and pre-flight safety checks intact.
- Write all source/config/Markdown files as UTF-8 without BOM.
- Include unit tests in `src-tauri/src/` for engine, manifest, or WAL changes.
