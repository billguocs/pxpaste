param([scriptblock]$RestartPxPaste = {
    param($FilePath)
    Start-Process -FilePath $FilePath -ArgumentList '--dashboard'
})
$ErrorActionPreference = 'Stop'
$package = $env:PX_PACKAGE
$exe = $env:PX_EXE
$folder = Split-Path -LiteralPath $exe
try {
    $parent = Get-Process -Id $env:PX_PARENT -ErrorAction SilentlyContinue
    if ($parent -and !$parent.WaitForExit(30000)) { throw 'PxPaste is still running.' }
    if ($package.EndsWith('.zip')) {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $archive = [IO.Compression.ZipFile]::OpenRead($package)
        $staged = Join-Path $folder ([IO.Path]::GetRandomFileName())
        try {
            $entry = @($archive.Entries | Where-Object Name -eq 'pxpaste.exe')
            if ($entry.Count -ne 1) { throw 'Invalid portable package' }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry[0], $staged)
            $backup = Join-Path $folder ([IO.Path]::GetRandomFileName())
            [IO.File]::Replace($staged, $exe, $backup)
            Remove-Item -LiteralPath $backup -ErrorAction SilentlyContinue
        } finally {
            $archive.Dispose()
            if (Test-Path -LiteralPath $staged) { Remove-Item -LiteralPath $staged }
        }
    } elseif ($package.EndsWith('.msi')) {
        $setup = Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -ArgumentList ('/i "' + $package + '" /passive /norestart') -Wait -PassThru
    } else {
        $arguments = '/S'
        if (Test-Path -LiteralPath (Join-Path $folder 'Uninstall.exe')) {
            $arguments += ' /D=' + $folder
        }
        $setup = Start-Process -FilePath $package -ArgumentList $arguments -Wait -PassThru
        $installed = Get-ItemPropertyValue -LiteralPath 'HKCU:\Software\PxPaste' -Name InstallDir
        $exe = Join-Path $installed 'pxpaste.exe'
    }
    if ($setup -and $setup.ExitCode -notin 0,3010) { throw "Setup failed ($($setup.ExitCode))" }
    & $RestartPxPaste $exe
    Remove-Item -LiteralPath $package -ErrorAction SilentlyContinue
    try { [IO.Directory]::Delete((Split-Path -LiteralPath $package)) } catch {}
} catch {
    if ($PSBoundParameters.ContainsKey("RestartPxPaste")) { throw }
    Add-Type -AssemblyName PresentationFramework
    [System.Windows.MessageBox]::Show("PxPaste update failed. $($_.Exception.Message)","PxPaste")
    Start-Process -FilePath 'explorer.exe' -ArgumentList ('/select,"' + $package + '"')
}
