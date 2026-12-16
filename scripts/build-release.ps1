<#
.SYNOPSIS
  Build PatchForge v1.0.0 from source (Sidecar + Tests + Frontend + NSIS Installer).
#>
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    Write-Host "[1/4] Publishing self-contained SteamSidecar (.NET 8 win-x64)..." -ForegroundColor Cyan
    $PublishDir = Join-Path $Root "steam-sidecar\publish-out"
    dotnet publish (Join-Path $Root "steam-sidecar\SteamSidecar.csproj") -c Release -r win-x64 -o $PublishDir
    if ($LASTEXITCODE -ne 0) { throw "dotnet publish failed" }

    $BinDir = Join-Path $Root "src-tauri\binaries"
    New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
    Copy-Item (Join-Path $PublishDir "SteamSidecar.exe") (Join-Path $BinDir "SteamSidecar-x86_64-pc-windows-msvc.exe") -Force

    Write-Host "[2/4] Running Rust engine test suite..." -ForegroundColor Cyan
    cargo test --manifest-path (Join-Path $Root "src-tauri\Cargo.toml")
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

    Write-Host "[3/4] Installing npm dependencies & building frontend..." -ForegroundColor Cyan
    if (-not (Test-Path (Join-Path $Root "node_modules"))) {
        npm install
        if ($LASTEXITCODE -ne 0) { throw "npm install failed" }
    }
    npm run build
    if ($LASTEXITCODE -ne 0) { throw "npm run build failed" }

    Write-Host "[4/4] Building Tauri v1.0.0 executable & NSIS installer..." -ForegroundColor Cyan
    npm run tauri build
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }

    $ExePath = Join-Path $Root "src-tauri\target\release\PatchForge.exe"
    $SetupPath = Get-ChildItem (Join-Path $Root "src-tauri\target\release\bundle\nsis\*.exe") | Select-Object -First 1
    Write-Host "Build complete:" -ForegroundColor Green
    Write-Host "  Executable: $ExePath"
    if ($SetupPath) {
        Write-Host "  Installer : $($SetupPath.FullName)"
    }
}
finally {
    Pop-Location
}
