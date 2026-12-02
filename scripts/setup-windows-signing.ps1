# Windows PowerShell 5.1+. No administrator rights or private-key export needed.
[CmdletBinding()]
param([switch]$TrustCurrentUser)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$signingDir = Join-Path $repoRoot '.local/signing'
$configPath = Join-Path $signingDir 'windows.self-signed.json'
$publicPath = Join-Path $signingDir 'PxPaste-self-signed.cer'
$subject = 'CN=PxPaste Local Development'
New-Item -ItemType Directory -Force -Path $signingDir | Out-Null

$cert = $null
if (Test-Path -LiteralPath $configPath) {
    $config = Get-Content -LiteralPath $configPath -Raw | ConvertFrom-Json
    $thumbprint = $config.thumbprint
    if ($thumbprint -notmatch '^[0-9A-Fa-f]{40}$') { throw 'Invalid saved certificate thumbprint.' }
    $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$thumbprint" -ErrorAction SilentlyContinue
    if (-not $cert -or -not $cert.HasPrivateKey -or $cert.NotAfter -le (Get-Date)) {
        throw 'Saved signing certificate is missing, expired, or has no private key.'
    }
    if ($cert.Subject -ne $subject -or '1.3.6.1.5.5.7.3.3' -notin $cert.EnhancedKeyUsageList.ObjectId) {
        throw 'Saved certificate is not the expected PxPaste code-signing certificate.'
    }
} else {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject `
        -FriendlyName 'PxPaste self-use code signing' -CertStoreLocation 'Cert:\CurrentUser\My' `
        -KeyAlgorithm RSA -KeyLength 3072 -HashAlgorithm SHA256 `
        -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddYears(3)
}

Export-Certificate -Cert $cert -FilePath $publicPath -Force | Out-Null
@{
    thumbprint = $cert.Thumbprint
    subject = $subject
    algorithm = 'sha256'
} | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $configPath -Encoding Ascii

if ($TrustCurrentUser) {
    Import-Certificate -FilePath $publicPath -CertStoreLocation 'Cert:\CurrentUser\Root' | Out-Null
    Import-Certificate -FilePath $publicPath -CertStoreLocation 'Cert:\CurrentUser\TrustedPublisher' | Out-Null
    Write-Host 'Trusted the PxPaste certificate for the current Windows user.'
}
Write-Host "Signing certificate: $($cert.Thumbprint) (expires $($cert.NotAfter.ToString('yyyy-MM-dd')))"
Write-Host "Public certificate: $publicPath"
