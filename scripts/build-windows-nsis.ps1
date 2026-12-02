# Builds Release pxpaste.exe and packages the current-user Windows x64 NSIS installer.
[CmdletBinding()]
param(
    [switch]$SkipCargoBuild,
    [switch]$SelfSign
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$version = '0.1.0'
$exePath = Join-Path $repoRoot 'target\release\pxpaste.exe'
$iconPath = Join-Path $repoRoot 'assets\icons\icon.ico'
$nsiPath = Join-Path $repoRoot 'packaging\windows\pxpaste.nsi'
$outDir = Join-Path $repoRoot 'target\release\bundle\nsis'
$outFile = Join-Path $outDir "PxPaste_${version}_x64-setup.exe"

Push-Location $repoRoot
try {
    if (-not $SkipCargoBuild) {
        Write-Host '[1/3] Building release binary (cargo build --release -p pxpaste)...'
        cargo build --release -p pxpaste
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    }

    if (-not (Test-Path -LiteralPath $exePath)) {
        throw "Release binary not found at $exePath"
    }

    if ($SelfSign) {
        Write-Host '[Sign] Signing pxpaste.exe with local self-signed certificate...'
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'setup-windows-signing.ps1')
        $cfg = Get-Content -LiteralPath (Join-Path $repoRoot '.local\signing\windows.self-signed.json') -Raw | ConvertFrom-Json
        $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$($cfg.thumbprint)"
        Set-AuthenticodeSignature -FilePath $exePath -Certificate $cert -HashAlgorithm SHA256 | Out-Null
    }

    Write-Host '[2/3] Locating NSIS makensis.exe...'
    $makensis = (Get-Command makensis -ErrorAction SilentlyContinue | Select-Object -First 1).Source
    if (-not $makensis -and (Test-Path "${env:ProgramFiles(x86)}\NSIS\makensis.exe")) {
        $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
    }
    if (-not $makensis -and (Test-Path "$env:ProgramFiles\NSIS\makensis.exe")) {
        $makensis = "$env:ProgramFiles\NSIS\makensis.exe"
    }
    if (-not $makensis) {
        $makensis = Get-ChildItem "$env:LOCALAPPDATA\tauri\NSIS*\makensis.exe" -ErrorAction SilentlyContinue |
            Select-Object -First 1 -ExpandProperty FullName
    }
    if (-not $makensis) {
        throw 'makensis.exe not found. Install NSIS 3.x or add makensis.exe to PATH.'
    }
    Write-Host "Using NSIS: $makensis"

    New-Item -ItemType Directory -Force -Path $outDir | Out-Null

    Write-Host "[3/3] Packaging $outFile..."
    & $makensis `
        "/DAPP_VERSION=$version" `
        "/DEXE_SOURCE=$exePath" `
        "/DICON_SOURCE=$iconPath" `
        "/DOUT_FILE=$outFile" `
        $nsiPath
    if ($LASTEXITCODE -ne 0) { throw "makensis failed with exit code $LASTEXITCODE" }

    if ($SelfSign) {
        $cfg = Get-Content -LiteralPath (Join-Path $repoRoot '.local\signing\windows.self-signed.json') -Raw | ConvertFrom-Json
        $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$($cfg.thumbprint)"
        Set-AuthenticodeSignature -FilePath $outFile -Certificate $cert -HashAlgorithm SHA256 | Out-Null
    }

    $sizeMb = [Math]::Round((Get-Item -LiteralPath $outFile).Length / 1MB, 2)
    Write-Host "[OK] Built installer: $outFile ($sizeMb MiB)"
} finally {
    Pop-Location
}
