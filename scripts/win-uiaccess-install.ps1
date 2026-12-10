# SPDX-License-Identifier: GPL-3.0-or-later
# Installs the uiAccess Hootkey that scripts\win-uiaccess.ps1 built and
# signed (D-048). Run it from an administrator's PowerShell on the Windows
# host:
#
#   .\scripts\win-uiaccess-install.ps1
#
# What it does, as administrator:
# 1. Checks that out\windows\uiaccess\hootkey.exe is signed by the key of
#    out\windows\uiaccess\hootkey-signing.cer, and unchanged since.
# 2. Puts that certificate in LocalMachine\Root, if it isn't there yet.
#    Windows then trusts whatever its key signs. It shows the certificate
#    and asks first.
# 3. Asks a Hootkey running from the install folder to quit, then copies
#    hootkey.exe into C:\Program Files\Hootkey\. uiAccess needs both: a
#    trusted signature, and a folder only administrators can write to.
#
# It doesn't start Hootkey: started from here, it would run as
# administrator. Start it from a normal PowerShell, or from Explorer.
#
# To undo it, as administrator:
#   Remove-Item -Recurse "$env:ProgramFiles\Hootkey"
#   Remove-Item Cert:\LocalMachine\Root\<thumbprint>
$ErrorActionPreference = 'Stop'

$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run it from an administrator''s PowerShell.'
}

$repo = Split-Path $PSScriptRoot -Parent
$exe = Join-Path $repo 'out\windows\uiaccess\hootkey.exe'
$cer = Join-Path $repo 'out\windows\uiaccess\hootkey-signing.cer'
$installDir = Join-Path $env:ProgramFiles 'Hootkey'
$installed = Join-Path $installDir 'hootkey.exe'
foreach ($f in $exe, $cer) {
    if (-not (Test-Path $f)) { throw "No $f. Run scripts\win-uiaccess.ps1 first." }
}

# 1. The signature.
$cert = Get-PfxCertificate -FilePath $cer
$signature = Get-AuthenticodeSignature $exe
if ($signature.SignerCertificate.Thumbprint -ne $cert.Thumbprint) {
    throw "$exe isn't signed by $cer."
}
# UnknownError: signed, but the root isn't trusted yet. Anything else, such
# as HashMismatch, means the file changed after signing.
if ($signature.Status -notin 'Valid', 'UnknownError') {
    throw "$exe's signature: $($signature.Status) $($signature.StatusMessage)"
}

# 2. Trust the certificate.
$root = "Cert:\LocalMachine\Root\$($cert.Thumbprint)"
if (-not (Test-Path $root)) {
    Write-Host 'This certificate goes into LocalMachine\Root, so Windows trusts what its key signs:'
    Write-Host "  $($cert.Subject), $($cert.Thumbprint), until $($cert.NotAfter.ToString('yyyy-MM-dd'))"
    if ((Read-Host 'Trust it? (y/n)') -ne 'y') { throw 'Stopped; nothing changed.' }
    Import-Certificate -FilePath $cer -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
}
$signature = Get-AuthenticodeSignature $exe
if ($signature.Status -ne 'Valid') {
    throw "$exe's signature still isn't valid: $($signature.Status) $($signature.StatusMessage)"
}

# 3. Quit the installed Hootkey, then copy.
$running = @(Get-Process hootkey -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $installed })
if ($running.Count -gt 0) {
    Start-Process -FilePath $installed -ArgumentList quit -Wait
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    $running | Where-Object { -not $_.HasExited } | Stop-Process -Force
}
New-Item -ItemType Directory -Force $installDir | Out-Null
Copy-Item $exe $installed -Force

Write-Host ''
Write-Host "Installed: $installed"
Write-Host "SHA-256:   $((Get-FileHash $installed -Algorithm SHA256).Hash)"
Write-Host ''
Write-Host 'Quit any other Hootkey, then start this one from a normal PowerShell:'
Write-Host "  Start-Process '$installed'"
