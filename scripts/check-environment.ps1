# Windows PowerShell 5.1+; no installation or machine configuration changes.
$ErrorActionPreference = 'Stop'
$failed = 0
function Check-Command([string]$Name, [string[]]$Arguments) {
    try {
        $output = & $Name @Arguments 2>&1
        if ($LASTEXITCODE -ne 0) { throw ($output -join "`n") }
        Write-Host "[OK] $Name $($Arguments -join ' '): $($output -join ' ')"
    } catch {
        Write-Host "[FAIL] $Name : $_"
        $script:failed++
    }
}
Check-Command 'git' @('--version')
Check-Command 'rustup' @('show', 'active-toolchain')
Check-Command 'rustc' @('--version')
Check-Command 'cargo' @('--version')
Check-Command 'cargo' @('fmt', '--version')
Check-Command 'cargo' @('clippy', '--version')
try {
    $hostInfo = & rustc -vV
    if ($LASTEXITCODE -ne 0 -or ($hostInfo -join ' ') -notmatch 'host: x86_64-pc-windows-msvc') {
        throw 'Expected x86_64-pc-windows-msvc; use rustup default stable-msvc.'
    }
    Write-Host '[OK] Rust host: x86_64-pc-windows-msvc'
} catch { Write-Host "[FAIL] $_"; $failed++ }
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vswhere) {
    $vsPath = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($vsPath) {
        Write-Host "[OK] MSVC Build Tools: $vsPath"
    } else { Write-Host '[FAIL] Complete MSVC x64/x86 tools not found'; $failed++ }
} else { Write-Host '[FAIL] Visual Studio Installer / vswhere missing'; $failed++ }
$sdkRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\Lib"
$sdk = @(Get-ChildItem $sdkRoot -Directory -ErrorAction SilentlyContinue | Where-Object {
    (Test-Path (Join-Path $_.FullName 'um\x64\kernel32.lib')) -and
    (Test-Path (Join-Path $_.FullName 'ucrt\x64\ucrt.lib'))
})
if ($sdk.Count -gt 0) { Write-Host "[OK] Windows SDK: $($sdk.Name -join ', ')" }
else { Write-Host '[FAIL] Windows SDK x64 libraries missing'; $failed++ }
if ($failed -gt 0) { Write-Host "Environment check failed: $failed item(s)."; exit 1 }
Write-Host 'Prerequisites OK. Pure Rust + Iced toolchain ready (zero Node/WebView2 dependencies required).'
exit 0
