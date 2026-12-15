# Builds a Windows x64 native MSI installer using WiX Toolset v4/v5 (zero Tauri / zero NSIS stub).
# Optionally signs both the staged pxpaste.exe and the resulting .msi using setup-windows-signing.ps1 + SignTool.
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-msi.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-msi.ps1 -SkipCargoBuild -SelfSign
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-msi.ps1 -SkipCargoBuild -SelfSign -TrustCurrentUser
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
$iconPath = Join-Path $repoRoot 'assets\icons\icon.ico'
$wxsPath = Join-Path $repoRoot 'packaging\windows\pxpaste.wxs'
$outDir = Join-Path $repoRoot 'target\release\bundle\msi'
$stageDir = Join-Path $outDir '_stage'
$stagedExe = Join-Path $stageDir 'pxpaste.exe'
$msiPath = Join-Path $outDir "PxPaste_${version}_x64.msi"
$shaPath = "$msiPath.sha256"

function Find-WixCli {
    # Prefer WiX v5 / v4 (no OSMF EULA gate) when installed side-by-side with v6/v7.
    $preferred = @(
        'C:\Program Files\WiX Toolset v5.0\bin\wix.exe',
        'C:\Program Files\WiX Toolset v4.0\bin\wix.exe',
        'C:\Program Files (x86)\WiX Toolset v4.0\bin\wix.exe',
        (Join-Path $env:USERPROFILE '.dotnet\tools\wix.exe')
    )
    foreach ($c in $preferred) {
        if (Test-Path -LiteralPath $c) { return $c }
    }
    $cmd = Get-Command wix.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    foreach ($root in @('C:\Program Files', 'C:\Program Files (x86)')) {
        $found = Get-ChildItem -Path "$root\WiX Toolset*\bin\wix.exe" -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending |
            Select-Object -First 1 -ExpandProperty FullName
        if ($found) { return $found }
    }
    return $null
}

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

    if (-not (Test-Path -LiteralPath $exeSource)) {
        throw "Release binary not found at $exeSource"
    }

    Write-Host '[2/3] Locating WiX Toolset CLI (wix.exe v4/v5)...'
    $wix = Find-WixCli
    if (-not $wix) {
        throw (
            "wix.exe (WiX Toolset CLI) not found.`n" +
            "Install WiX v5 cleanly (no Tauri required):`n" +
            "  winget install --id WiXToolset.WiXCLI --version 5.0.2.0 -e`n" +
            "  # OR if .NET SDK is installed:`n" +
            "  dotnet tool install --global wix`n" +
            "For immediate zero-dependency packaging right now, use:`n" +
            "  powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-portable.ps1 -SkipCargoBuild -SelfSign"
        )
    }
    Write-Host "Using WiX: $wix"

    New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
    Copy-Item -LiteralPath $exeSource -Destination $stagedExe -Force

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
        Write-Host '[Sign] Signing staged pxpaste.exe before MSI packaging...'
        Sign-Artifact -FilePath $stagedExe -Thumbprint $thumbprint
        Sign-Artifact -FilePath $helper -Thumbprint $thumbprint
    }

    Write-Host "[3/3] Building native MSI installer $msiPath..."
    if (Test-Path -LiteralPath $msiPath) {
        Remove-Item -LiteralPath $msiPath -Force
    }
    & $wix build `
        -arch x64 `
        -d "AppVersion=$version" `
        -d "HelperSource=$helper" `
        -d "ExeSource=$stagedExe" `
        -d "IconSource=$iconPath" `
        -o $msiPath `
        $wxsPath
    if ($LASTEXITCODE -ne 0) { throw "wix build failed with exit code $LASTEXITCODE" }

    if ($SelfSign -and $thumbprint) {
        Write-Host '[Sign] Signing MSI installer...'
        Sign-Artifact -FilePath $msiPath -Thumbprint $thumbprint
        $sigInfo = Get-AuthenticodeSignature -FilePath $msiPath
        Write-Host "[Sign] MSI signature status: $($sigInfo.Status) (Thumbprint: $thumbprint)"
    }

    Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue

    $hash = (Get-FileHash -LiteralPath $msiPath -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $(Split-Path -Leaf $msiPath)" | Set-Content -LiteralPath $shaPath -Encoding Ascii

    $sizeMiB = [math]::Round((Get-Item -LiteralPath $msiPath).Length / 1MB, 2)
    Write-Host "[OK] Built native MSI installer: $msiPath ($sizeMiB MiB)"
    Write-Host "[OK] SHA-256: $hash"
} finally {
    Pop-Location
}
