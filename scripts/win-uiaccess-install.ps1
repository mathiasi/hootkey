# SPDX-License-Identifier: GPL-3.0-or-later
# Installs the uiAccess Hootkey that scripts\win-uiaccess.ps1 built and
# signed (D-048). Run it from an administrator's PowerShell on the Windows
# host:
#
#   .\scripts\win-uiaccess-install.ps1
#
# What it does, as administrator:
# 1. Reads out\windows\uiaccess\hootkey-signing.cer once, and checks that
#    out\windows\uiaccess\hootkey.exe is signed by its key and unchanged
#    since.
# 2. Copies hootkey.exe into C:\Program Files\Hootkey\ under a new name,
#    where only administrators can change it, and checks that copy the same
#    way. Everything after this uses only the copy and the certificate it
#    read in step 1.
# 3. Puts that certificate in LocalMachine\Root, if it isn't there yet.
#    Windows then trusts whatever its key signs. It shows the certificate
#    and asks first.
# 4. Checks that Windows now finds the copy's signature valid, has the copy
#    ask a Hootkey running from the install folder to quit, and puts the
#    copy in place of hootkey.exe. uiAccess needs both: a trusted
#    signature, and a folder only administrators can write to.
#
# If a step fails, the old hootkey.exe stays as it was, the copy is
# deleted, and a certificate this run trusted is taken out again.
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
# An .exe, so it can be started to send `quit` (step 4).
$staged = Join-Path $installDir 'hootkey-new.exe'
foreach ($f in $exe, $cer) {
    if (-not (Test-Path $f)) { throw "No $f. Run scripts\win-uiaccess.ps1 first." }
}

# Signed by $cert's key, and unchanged since. Before the certificate is
# trusted, Windows says UnknownError (the root isn't trusted); anything
# else, such as HashMismatch, means the file changed after signing.
function Assert-Signed([string]$file, [string[]]$accept) {
    $signature = Get-AuthenticodeSignature $file
    if ($signature.SignerCertificate.Thumbprint -ne $cert.Thumbprint) {
        throw "$file isn't signed by $($cert.Subject), $($cert.Thumbprint)."
    }
    if ($signature.Status -notin $accept) {
        throw "$file's signature: $($signature.Status) $($signature.StatusMessage)"
    }
}

# Puts $new in place of $target with renames alone, which never delete: the
# old file goes aside first, and comes back if the new one can't take its
# place. Move-Item -Force deletes the old file first, and keeps it deleted
# if the move then fails, such as while a scanner holds the new file open.
function Set-Installed([string]$new, [string]$target) {
    $old = "$target.old"
    # A run that failed between the two renames below, and then failed to
    # put the old build back, left it only as $old: put it back first, so
    # it isn't deleted.
    if (-not (Test-Path -LiteralPath $target) -and (Test-Path -LiteralPath $old)) {
        Rename-Item -LiteralPath $old (Split-Path $target -Leaf)
    }
    Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
    $hadOld = Test-Path -LiteralPath $target
    if ($hadOld) { Rename-Item -LiteralPath $target (Split-Path $old -Leaf) }
    try {
        Rename-Item -LiteralPath $new (Split-Path $target -Leaf)
    } catch {
        if ($hadOld) { Rename-Item -LiteralPath $old (Split-Path $target -Leaf) }
        throw
    }
    Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
}

# 1. The certificate, read once, and the build.
$cert = Get-PfxCertificate -FilePath $cer
Assert-Signed $exe 'Valid', 'UnknownError'

# 2. A copy where only administrators can change it.
New-Item -ItemType Directory -Force $installDir | Out-Null
Copy-Item $exe $staged -Force
$root = "Cert:\LocalMachine\Root\$($cert.Thumbprint)"
$trusted = $false
try {
    Assert-Signed $staged 'Valid', 'UnknownError'

    # 3. Trust the certificate that was shown, from memory, not the file.
    if (-not (Test-Path $root)) {
        Write-Host 'This certificate goes into LocalMachine\Root, so Windows trusts what its key signs:'
        Write-Host "  $($cert.Subject), $($cert.Thumbprint), until $($cert.NotAfter.ToString('yyyy-MM-dd'))"
        if ((Read-Host 'Trust it? (y/n)') -ne 'y') { throw 'Stopped; nothing changed.' }
        $store = [Security.Cryptography.X509Certificates.X509Store]::new('Root', 'LocalMachine')
        $store.Open('ReadWrite')
        try { $store.Add($cert) } finally { $store.Close() }
        $trusted = $true
    }

    # 4. Valid now, then replace the installed one. A Hootkey running from
    # this folder is asked to quit by the new copy, just checked: so the
    # installed one is never run as administrator, and it needn't still
    # start, as it may not once its signature has expired. `quit` finds
    # Hootkey by its window, so it reaches only this session's; one in
    # another user's session, or one that doesn't quit, is stopped.
    Assert-Signed $staged 'Valid'
    $running = @(Get-Process hootkey -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $installed })
    if ($running.Count -gt 0) {
        $session = (Get-Process -Id $PID).SessionId
        if (@($running | Where-Object { $_.SessionId -eq $session }).Count -gt 0) {
            try {
                Start-Process -FilePath $staged -ArgumentList quit -Wait
            } catch {
                Write-Warning "Couldn't ask Hootkey to quit, so it is stopped instead: $_"
            }
        }
        $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
        $running | Where-Object { -not $_.HasExited } | Stop-Process -Force
    }
    Set-Installed $staged $installed
} catch {
    Remove-Item $staged -Force -ErrorAction SilentlyContinue
    if ($trusted) {
        $store = [Security.Cryptography.X509Certificates.X509Store]::new('Root', 'LocalMachine')
        $store.Open('ReadWrite')
        try { $store.Remove($cert) } finally { $store.Close() }
        Write-Host "Took $($cert.Thumbprint) out of LocalMachine\Root again."
    }
    throw
}

Write-Host ''
Write-Host "Installed: $installed"
Write-Host "SHA-256:   $((Get-FileHash $installed -Algorithm SHA256).Hash)"
Write-Host ''
Write-Host 'Quit any other Hootkey, then start this one from a normal PowerShell:'
Write-Host "  Start-Process '$installed'"
