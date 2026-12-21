<#
.SYNOPSIS
  Build PatchForge for Steam on Windows (Sidecar + CLI + Tests + Frontend + NSIS Installer).
#>
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    Write-Host "[1/5] Publishing self-contained SteamSidecar (.NET 8 win-x64)..." -ForegroundColor Cyan
    $PublishDir = Join-Path $Root "steam-sidecar\publish-out-win"
    dotnet publish (Join-Path $Root "steam-sidecar\SteamSidecar.csproj") -c Release -r win-x64 -o $PublishDir
    if ($LASTEXITCODE -ne 0) { throw "dotnet publish failed" }

    $BinDir = Join-Path $Root "src-tauri\binaries"
    New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
    Copy-Item (Join-Path $PublishDir "SteamSidecar.exe") (Join-Path $BinDir "SteamSidecar-x86_64-pc-windows-msvc.exe") -Force

    Write-Host "[2/5] Building headless patchforge-cli.exe..." -ForegroundColor Cyan
    cargo build --release -p patchforge-cli
    if ($LASTEXITCODE -ne 0) { throw "patchforge-cli build failed" }
    Copy-Item (Join-Path $Root "target\release\patchforge-cli.exe") (Join-Path $BinDir "patchforge-cli-x86_64-pc-windows-msvc.exe") -Force

    Write-Host "[3/5] Running Rust workspace test suite..." -ForegroundColor Cyan
    cargo test --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

    Write-Host "[4/5] Installing npm dependencies & building frontend..." -ForegroundColor Cyan
    if (-not (Test-Path (Join-Path $Root "node_modules"))) {
        npm ci
        if ($LASTEXITCODE -ne 0) { throw "npm ci failed" }
    }
    npm run build
    if ($LASTEXITCODE -ne 0) { throw "npm run build failed" }

    Write-Host "[5/5] Building Tauri Windows executable & NSIS installer..." -ForegroundColor Cyan
    npx tauri build --bundles nsis
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }

    $ExePath = Join-Path $Root "target\release\patchforge.exe"
    $CliPath = Join-Path $Root "target\release\patchforge-cli.exe"
    $SetupPath = Get-ChildItem (Join-Path $Root "target\release\bundle\nsis\*.exe") | Select-Object -First 1
    Write-Host "Build complete:" -ForegroundColor Green
    Write-Host "  GUI       : $ExePath"
    Write-Host "  CLI       : $CliPath"
    if ($SetupPath) {
        Write-Host "  Installer : $($SetupPath.FullName)"
    }
}
finally {
    Pop-Location
}
