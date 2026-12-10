# SPDX-License-Identifier: GPL-3.0-or-later
# Builds and signs D-048's second Hootkey: the same code, with uiAccess in
# its manifest, so it gets the hotkey and the hints over apps that run as
# administrator, and its overlay sits above Windows' own popups. Run it from
# a normal PowerShell on the Windows host, not an administrator's:
#
#   .\scripts\win-uiaccess.ps1 [-NewCertificate] [-Years 5]
#
# Then install it from an administrator's PowerShell with
# scripts\win-uiaccess-install.ps1, which says what it does first.
#
# What it does:
# 1. Builds hootkey.exe with HOOTKEY_UIACCESS=1 (crates/hootkey/build.rs),
#    in target\uiaccess so the default build's files stay apart, and copies
#    it to out\windows\uiaccess\.
# 2. Signs it with the key of "CN=Hootkey local signing" in your own
#    certificate store (Cert:\CurrentUser\My). The key can't be exported,
#    and nothing is sent anywhere: no timestamp server.
# 3. Writes the certificate's public part to
#    out\windows\uiaccess\hootkey-signing.cer, for the install script.
#
# The first time, there is no certificate, and the script stops unless you
# pass -NewCertificate. That makes a self-signed code-signing certificate
# that lasts -Years years, as Spike K's did: RSA 3072, code signing only, and
# an end entity, so it can't sign other certificates. Once the install
# script puts it in LocalMachine\Root, Windows trusts whatever its key signs,
# and any program running as you can use the key. Without a timestamp, a
# signature stops counting when the certificate expires: then make a new one
# and install again.
param([switch]$NewCertificate, [int]$Years = 5)
$ErrorActionPreference = 'Stop'

$subject = 'CN=Hootkey local signing'
$repo = Split-Path $PSScriptRoot -Parent
$outDir = Join-Path $repo 'out\windows\uiaccess'
$exe = Join-Path $outDir 'hootkey.exe'
$cer = Join-Path $outDir 'hootkey-signing.cer'

# 1. Build.
$targetDir = Join-Path $repo 'target\uiaccess'
$env:HOOTKEY_UIACCESS = '1'
try {
    cargo build --release --locked -p hootkey --target-dir $targetDir
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)." }
} finally {
    Remove-Item Env:\HOOTKEY_UIACCESS
}
New-Item -ItemType Directory -Force $outDir | Out-Null
Copy-Item (Join-Path $targetDir 'release\hootkey.exe') $exe -Force

$text = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($exe))
if ($text -notmatch 'level="asInvoker"\s+uiAccess="true"') {
    throw "The build's manifest doesn't ask for uiAccess: $exe"
}

# 2. The certificate. Only an end entity: it says it isn't a CA, so it can't
# sign other certificates, whether it was made here or found.
function Test-EndEntity($cert) {
    $constraints = $cert.Extensions |
        Where-Object { $_ -is [Security.Cryptography.X509Certificates.X509BasicConstraintsExtension] }
    [bool]($constraints -and -not $constraints.CertificateAuthority)
}
$now = Get-Date
$certs = @(Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert |
    Where-Object { $_.Subject -eq $subject -and $_.HasPrivateKey -and $_.NotAfter -gt $now -and (Test-EndEntity $_) } |
    Sort-Object NotAfter -Descending)
if ($certs.Count -eq 0) {
    if (-not $NewCertificate) {
        throw "No certificate `"$subject`" with its key, and not a CA, in Cert:\CurrentUser\My. Run again with -NewCertificate to make one (see the top of this script)."
    }
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject `
        -CertStoreLocation Cert:\CurrentUser\My -KeyExportPolicy NonExportable `
        -KeyAlgorithm RSA -KeyLength 3072 -HashAlgorithm SHA256 -NotAfter $now.AddYears($Years) `
        -TextExtension @('2.5.29.19={critical}{text}CA=0')
    if (-not (Test-EndEntity $cert)) {
        Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey
        throw 'The new certificate could sign other certificates, so it was deleted again.'
    }
    Write-Host "Made `"$subject`", until $($cert.NotAfter.ToString('yyyy-MM-dd')): $($cert.Thumbprint)"
} else {
    $cert = $certs[0]
}
Export-Certificate -Cert $cert -FilePath $cer -Type CERT | Out-Null

# 3. Sign.
$signed = Set-AuthenticodeSignature -FilePath $exe -Certificate $cert -HashAlgorithm SHA256
if ($signed.SignerCertificate.Thumbprint -ne $cert.Thumbprint) {
    throw "Signing failed: $($signed.Status) $($signed.StatusMessage)"
}
# Before the install script trusts the certificate, Windows says the root
# isn't trusted (UnknownError). Anything else is wrong.
if ($signed.Status -notin 'Valid', 'UnknownError') {
    throw "Signing failed: $($signed.Status) $($signed.StatusMessage)"
}

$hash = (Get-FileHash $exe -Algorithm SHA256).Hash
Write-Host ''
Write-Host "Signed:      $exe"
Write-Host "SHA-256:     $hash"
Write-Host "Certificate: $subject, $($cert.Thumbprint), until $($cert.NotAfter.ToString('yyyy-MM-dd'))"
Write-Host "Signature:   $($signed.Status)"
Write-Host ''
Write-Host 'Next, from an administrator''s PowerShell:'
Write-Host "  & '$(Join-Path $repo 'scripts\win-uiaccess-install.ps1')'"
