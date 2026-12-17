<#
.SYNOPSIS
  Bumps version across PatchForge manifests, runs tests, commits, tags, and pushes to trigger an automated GitHub Release.
.PARAMETER Version
  Semantic version without leading 'v' (e.g. 1.0.1).
#>
param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$')]
    [string]$Version
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Save-Utf8NoBom([string]$Path, [string]$Text) {
    $normalized = $Text -replace "`r`n", "`n"
    [System.IO.File]::WriteAllText($Path, $normalized, $Utf8NoBom)
}

Push-Location $Root
try {
    $pkgPath = Join-Path $Root "package.json"
    $pkgText = [System.IO.File]::ReadAllText($pkgPath, $Utf8NoBom)
    $pkgText = [regex]::Replace($pkgText, '("version"\s*:\s*")[^"]+(")', "`${1}$Version`${2}", 1)
    Save-Utf8NoBom $pkgPath $pkgText

    $cargoPath = Join-Path $Root "src-tauri\Cargo.toml"
    $cargoText = [System.IO.File]::ReadAllText($cargoPath, $Utf8NoBom)
    $cargoText = [regex]::Replace($cargoText, '(?m)^version\s*=\s*"[^"]+"', "version = `"$Version`"", 1)
    Save-Utf8NoBom $cargoPath $cargoText

    $tauriConfPath = Join-Path $Root "src-tauri\tauri.conf.json"
    $tauriText = [System.IO.File]::ReadAllText($tauriConfPath, $Utf8NoBom)
    $tauriText = [regex]::Replace($tauriText, '("version"\s*:\s*")[^"]+(")', "`${1}$Version`${2}", 1)
    Save-Utf8NoBom $tauriConfPath $tauriText

    $csprojPath = Join-Path $Root "steam-sidecar\SteamSidecar.csproj"
    $csprojText = [System.IO.File]::ReadAllText($csprojPath, $Utf8NoBom)
    $csprojText = [regex]::Replace($csprojText, '<Version>[^<]+</Version>', "<Version>$Version</Version>", 1)
    Save-Utf8NoBom $csprojPath $csprojText

    npm install --package-lock-only
    if ($LASTEXITCODE -ne 0) { throw "npm install --package-lock-only failed" }

    cargo test --manifest-path (Join-Path $Root "src-tauri\Cargo.toml")
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

    $tag = "v$Version"
    git add package.json package-lock.json src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/tauri.conf.json steam-sidecar/SteamSidecar.csproj
    git commit -m "Release $tag"
    if ($LASTEXITCODE -ne 0) { throw "git commit failed" }

    git tag -a $tag -m "PatchForge $tag"
    if ($LASTEXITCODE -ne 0) { throw "git tag failed" }

    git push origin main
    if ($LASTEXITCODE -ne 0) { throw "git push main failed" }

    git push origin $tag
    if ($LASTEXITCODE -ne 0) { throw "git push $tag failed" }

    Write-Host "Pushed $tag — GitHub Actions Release workflow is now running." -ForegroundColor Green
}
finally {
    Pop-Location
}
