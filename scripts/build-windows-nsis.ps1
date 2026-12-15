# Builds the pure Rust + Iced release binary and packages a Windows x64 NSIS installer
# using official standalone NSIS 3.x (zero Tauri / zero WebView2 dependencies).
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-nsis.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-nsis.ps1 -SkipCargoBuild -SelfSign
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
$exePath = Join-Path $repoRoot 'target\release\pxpaste.exe'
$iconPath = Join-Path $repoRoot 'assets\icons\icon.ico'
$nsiPath = Join-Path $repoRoot 'packaging\windows\pxpaste.nsi'
$outDir = Join-Path $repoRoot 'target\release\bundle\nsis'
$stageDir = Join-Path $outDir '_stage'
$stagedExe = Join-Path $stageDir 'pxpaste.exe'
$outFile = Join-Path $outDir "PxPaste_${version}_x64-setup.exe"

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

function Sign-Artifact([string]$FilePath, [string]$Thumbprint) {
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

    if (-not (Test-Path -LiteralPath $exePath)) {
        throw "Release binary not found at $exePath"
    }

    Write-Host '[2/3] Locating official NSIS makensis.exe...'
    $makensis = (Get-Command makensis -ErrorAction SilentlyContinue | Select-Object -First 1).Source
    if (-not $makensis -and (Test-Path "${env:ProgramFiles(x86)}\NSIS\makensis.exe")) {
        $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
    }
    if (-not $makensis -and (Test-Path "$env:ProgramFiles\NSIS\makensis.exe")) {
        $makensis = "$env:ProgramFiles\NSIS\makensis.exe"
    }
    if (-not $makensis) {
        throw (
            "makensis.exe not found. Install official standalone NSIS (no Tauri required):`n" +
            "  winget install --id NSIS.NSIS -e`n" +
            "Or use portable ZIP / WiX MSI packaging instead:`n" +
            "  .\scripts\build-windows-portable.ps1 -SkipCargoBuild -SelfSign`n" +
            "  .\scripts\build-windows-msi.ps1 -SkipCargoBuild -SelfSign"
        )
    }
    Write-Host "Using NSIS: $makensis"

    New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
    Copy-Item -LiteralPath $exePath -Destination $stagedExe -Force

    & (Join-Path $PSScriptRoot 'build-windows-helper.ps1') -StageDir $stageDir
    $helper = Join-Path $stageDir 'ClosePxPaste.exe'
    $thumbprint = $null
    if ($SelfSign) {
        Write-Host '[Sign] Preparing local self-signed Authenticode certificate...'
        $setupArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $PSScriptRoot 'setup-windows-signing.ps1'))
        if ($TrustCurrentUser) { $setupArgs += '-TrustCurrentUser' }
        & powershell.exe @setupArgs
        if ($LASTEXITCODE -ne 0) { throw "setup-windows-signing.ps1 failed with exit code $LASTEXITCODE" }

        $cfg = Get-Content -LiteralPath (Join-Path $repoRoot '.local\signing\windows.self-signed.json') -Raw | ConvertFrom-Json
        $thumbprint = $cfg.thumbprint
        Write-Host '[Sign] Signing staged pxpaste.exe...'
        Sign-Artifact -FilePath $stagedExe -Thumbprint $thumbprint
        Sign-Artifact -FilePath $helper -Thumbprint $thumbprint
    }

    Write-Host "[3/3] Packaging $outFile..."
    & $makensis `
        "/DAPP_VERSION=$version" `
        "/DHELPER_SOURCE=$helper" `
        "/DEXE_SOURCE=$stagedExe" `
        "/DICON_SOURCE=$iconPath" `
        "/DOUT_FILE=$outFile" `
        $nsiPath
    if ($LASTEXITCODE -ne 0) { throw "makensis failed with exit code $LASTEXITCODE" }

    if ($SelfSign -and $thumbprint) {
        Write-Host '[Sign] Signing NSIS installer...'
        Sign-Artifact -FilePath $outFile -Thumbprint $thumbprint
    }

    Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue

    $sizeMiB = [math]::Round((Get-Item -LiteralPath $outFile).Length / 1MB, 2)
    Write-Host "[OK] Built installer: $outFile ($sizeMiB MiB)"
} finally {
    Pop-Location
}
