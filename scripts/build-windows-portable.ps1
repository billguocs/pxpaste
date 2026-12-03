# Builds a clean Windows x64 Portable ZIP package for PxPaste (pure Rust + Iced).
# Optionally applies a local Authenticode self-signature via setup-windows-signing.ps1 + SignTool.
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-portable.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-portable.ps1 -SkipCargoBuild -SelfSign
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-portable.ps1 -SkipCargoBuild -SelfSign -TrustCurrentUser
[CmdletBinding()]
param(
    [switch]$SkipCargoBuild,
    [switch]$SelfSign,
    [switch]$TrustCurrentUser
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$metadataJson = cargo metadata --locked --no-deps --format-version 1 --manifest-path (Join-Path $repoRoot 'Cargo.toml')
if ($LASTEXITCODE -ne 0) { throw 'Failed to read Cargo package version' }
$version = (($metadataJson | ConvertFrom-Json).packages | Where-Object { $_.name -eq 'pxpaste' }).version
if (-not $version) { throw 'pxpaste package version is missing' }
$exeSource = Join-Path $repoRoot 'target\release\pxpaste.exe'
$bundleRoot = Join-Path $repoRoot 'target\release\bundle\portable'
$stageName = "PxPaste_${version}_x64"
$stageDir = Join-Path $bundleRoot $stageName
$stagedExe = Join-Path $stageDir 'pxpaste.exe'
$zipSuffix = if ($SelfSign) { 'portable-signed' } else { 'portable' }
$zipPath = Join-Path $bundleRoot "PxPaste_${version}_x64-${zipSuffix}.zip"
$shaPath = "$zipPath.sha256"

function Find-SignTool {
    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    $kitsBin = 'C:\Program Files (x86)\Windows Kits\10\bin'
    if (Test-Path -LiteralPath $kitsBin) {
        $found = Get-ChildItem -LiteralPath $kitsBin -Directory -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending |
            ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
            Where-Object { Test-Path -LiteralPath $_ } |
            Select-Object -First 1
        if ($found) { return $found }
    }
    return $null
}

function Sign-BinaryFile([string]$FilePath, [string]$Thumbprint) {
    $signtool = Find-SignTool
    if ($signtool) {
        & $signtool sign /sha1 $Thumbprint /fd SHA256 /d 'PxPaste' $FilePath
        if ($LASTEXITCODE -ne 0) {
            throw "signtool.exe failed with exit code $LASTEXITCODE on $FilePath"
        }
    } else {
        $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$Thumbprint"
        $sig = Set-AuthenticodeSignature -FilePath $FilePath -Certificate $cert -HashAlgorithm SHA256
        if ($sig.Status -eq 'HashMismatch' -or $sig.Status -eq 'NotSigned') {
            throw "Set-AuthenticodeSignature failed ($($sig.Status)) on $FilePath"
        }
    }
}

Push-Location $repoRoot
try {
    if (-not $SkipCargoBuild) {
        Write-Host '[1/3] Building release binary (cargo build --release -p pxpaste)...'
        cargo build --locked --release -p pxpaste
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    }

    if (-not (Test-Path -LiteralPath $exeSource)) {
        throw "Release binary not found at $exeSource"
    }

    Write-Host "[2/3] Staging portable bundle at $stageDir..."
    if (Test-Path -LiteralPath $stageDir) {
        Remove-Item -LiteralPath $stageDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
    Copy-Item -LiteralPath $exeSource -Destination $stagedExe -Force

    $signNote = ''
    if ($SelfSign) {
        Write-Host '[Sign] Preparing local self-signed Authenticode certificate...'
        $setupArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $PSScriptRoot 'setup-windows-signing.ps1'))
        if ($TrustCurrentUser) { $setupArgs += '-TrustCurrentUser' }
        & powershell.exe @setupArgs
        if ($LASTEXITCODE -ne 0) { throw "setup-windows-signing.ps1 failed with exit code $LASTEXITCODE" }

        $cfgPath = Join-Path $repoRoot '.local\signing\windows.self-signed.json'
        $cerPath = Join-Path $repoRoot '.local\signing\PxPaste-self-signed.cer'
        $cfg = Get-Content -LiteralPath $cfgPath -Raw | ConvertFrom-Json
        Sign-BinaryFile -FilePath $stagedExe -Thumbprint $cfg.thumbprint
        if (Test-Path -LiteralPath $cerPath) {
            Copy-Item -LiteralPath $cerPath -Destination (Join-Path $stageDir 'PxPaste-self-signed.cer') -Force
        }
        $sigInfo = Get-AuthenticodeSignature -FilePath $stagedExe
        Write-Host "[Sign] Staged pxpaste.exe signature status: $($sigInfo.Status) (Thumbprint: $($cfg.thumbprint))"
        $signNote = @"

Self-Signed Certificate:
  pxpaste.exe is signed with your local certificate ($($cfg.thumbprint)).
  To trust it on your own Windows account (no admin required):
    Import-Certificate -FilePath .\PxPaste-self-signed.cer -CertStoreLocation Cert:\CurrentUser\Root
    Import-Certificate -FilePath .\PxPaste-self-signed.cer -CertStoreLocation Cert:\CurrentUser\TrustedPublisher
"@
    }

    $readmeContent = @"
PxPaste v$version (Windows x64 Portable)
========================================

Quick Start:
  - Double-click pxpaste.exe to run in the system tray.
  - Or run: pxpaste.exe --dashboard
  - Default shortcuts:
      Ctrl+Shift+1  Capture region
      Ctrl+Shift+2  Pin from clipboard
      Ctrl+Shift+3  Restore last closed pin
      Ctrl+Shift+4  Toggle active pin group visibility

Portable Data Directory (optional):
  By default, settings and history are stored in %LOCALAPPDATA%\PxPaste.
  Set environment variable PXPASTE_DATA_DIR=.\data before launch for fully self-contained portable storage.
$signNote
"@
    Set-Content -LiteralPath (Join-Path $stageDir 'README.txt') -Value $readmeContent -Encoding UTF8

    Write-Host "[3/3] Creating ZIP archive $zipPath..."
    if (Test-Path -LiteralPath $zipPath) {
        Remove-Item -LiteralPath $zipPath -Force
    }
    Compress-Archive -Path $stageDir -DestinationPath $zipPath -CompressionLevel Optimal

    $hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $(Split-Path -Leaf $zipPath)" | Set-Content -LiteralPath $shaPath -Encoding Ascii

    $sizeMiB = [math]::Round((Get-Item -LiteralPath $zipPath).Length / 1MB, 2)
    Write-Host "[OK] Built portable archive: $zipPath ($sizeMiB MiB)"
    Write-Host "[OK] SHA-256: $hash"
} finally {
    Pop-Location
}
