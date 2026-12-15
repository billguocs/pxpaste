param([Parameter(Mandatory)][string]$StageDir)
$ErrorActionPreference = 'Stop'
$compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$source = Join-Path $PSScriptRoot '..\packaging\windows\ClosePxPaste.cs'
$helper = Join-Path $StageDir 'ClosePxPaste.exe'
& $compiler /nologo /target:winexe /platform:x64 /optimize+ "/out:$helper" $source
if ($LASTEXITCODE -ne 0) { throw 'Unable to build the installer process helper' }
