<#
.SYNOPSIS
  Builds Orbit in release mode and packages it for Windows:
  dist/orbit-<version>-<target>.zip with orbit-desktop.exe (the app), orbit.exe (the CLI), orbitd.exe,
  orbit-hook.exe (what agents' hooks run inside Orbit's terminals; it must sit next to the app) and README.md.
  The finished archive is checked: every executable must be in it.
  There is no installer: orbit:// links are registered for the user (HKCU\Software\Classes\orbit) by
  the app itself on its first start, or from Settings > General > Links (crates/orbit-app/src/url_scheme.rs).

.EXAMPLE
  ./scripts/bundle.ps1
  ./scripts/bundle.ps1 -Target aarch64-pc-windows-msvc -Out dist
#>
param(
    [string] $Target = "",
    [string] $Out = "",
    [switch] $NoBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $Target) {
    $Target = (rustc -vV | Select-String '^host: (.+)$').Matches[0].Groups[1].Value.Trim()
}
if (-not $Out) { $Out = Join-Path $root 'dist' }
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
# Honors CARGO_TARGET_DIR and .cargo/config.toml.
$targetDir = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
$bin = Join-Path $targetDir "$Target/release"

if (-not $NoBuild) {
    cargo build --release --locked --target $Target -p orbit-app --bin orbit-desktop --bin orbit-hook -p orbit-cli --bin orbit -p orbitd --bin orbitd
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
}

$name = "orbit-$version-$Target"
$stage = Join-Path ([System.IO.Path]::GetTempPath()) ([System.Guid]::NewGuid().ToString())
$dir = Join-Path $stage $name
New-Item -ItemType Directory -Force $dir | Out-Null
New-Item -ItemType Directory -Force $Out | Out-Null
$exes = @('orbit-desktop.exe', 'orbit.exe', 'orbitd.exe', 'orbit-hook.exe')
try {
    foreach ($exe in $exes) {
        $path = Join-Path $bin $exe
        if (-not (Test-Path $path)) { throw "$path is missing; build it first" }
        Copy-Item $path $dir
    }
    Copy-Item README.md $dir
    $archive = Join-Path (Resolve-Path $Out) "$name.zip"
    if (Test-Path $archive) { Remove-Item $archive -Confirm:$false }
    Compress-Archive -Path $dir -DestinationPath $archive

    # Check what a user will unpack, not the staging folder.
    $check = Join-Path $stage 'check'
    Expand-Archive -Path $archive -DestinationPath $check
    foreach ($exe in $exes) {
        $found = Join-Path $check "$name/$exe"
        if (-not (Test-Path $found)) { throw "the archive has no $name/$exe" }
        Write-Host "ok  $name/$exe"
    }
    $archive
} finally {
    Remove-Item -Recurse -Force $stage -Confirm:$false
}
