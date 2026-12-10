# SPDX-License-Identifier: GPL-3.0-or-later
# Installs the uiAccess Hootkey that scripts\win-uiaccess.ps1 built and
# signed (D-048). Run it from an administrator's PowerShell on the Windows
# host:
#
#   .\scripts\win-uiaccess-install.ps1
#
# What it does, as administrator:
# 1. Reads out\windows\uiaccess\hootkey-signing.cer once, checks that it
#    isn't a CA, so it can't sign other certificates, and checks that
#    out\windows\uiaccess\hootkey.exe is signed by its key and unchanged
#    since.
# 2. Copies hootkey.exe into C:\Program Files\Hootkey\ under a new name,
#    where only administrators can change it, and checks that copy the same
#    way. Everything after this uses only the copy and the certificate it
#    read in step 1.
# 3. Puts that certificate in LocalMachine\Root, if it isn't there yet.
#    Windows then trusts whatever its key signs. It shows the certificate
#    and asks first.
# 4. Checks that Windows now finds the copy's signature valid, asks a
#    Hootkey running from the install folder to quit, and puts the copy in
#    place of hootkey.exe. uiAccess needs both: a trusted signature, and a
#    folder only administrators can write to.
#
# One install runs at a time. If a step fails, the old hootkey.exe stays as
# it was, the copy is deleted, and a certificate this run trusted is taken
# out again. If an earlier run left the old build only as hootkey.exe.old,
# it is put back first.
#
# It runs no Hootkey: started from here, Hootkey would run as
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
$staged = Join-Path $installDir 'hootkey-new.exe'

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
    $hadOld = Test-Path -LiteralPath $target
    if ($hadOld) {
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
        Rename-Item -LiteralPath $target (Split-Path $old -Leaf)
    }
    try {
        Rename-Item -LiteralPath $new (Split-Path $target -Leaf)
    } catch {
        if ($hadOld) { Rename-Item -LiteralPath $old (Split-Path $target -Leaf) }
        throw
    }
    Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
}

Add-Type -Namespace Hootkey -Name Install -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr FindWindowW(string className, IntPtr windowName);
[DllImport("user32.dll")]
public static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);
[DllImport("user32.dll", SetLastError = true)]
[return: MarshalAs(UnmanagedType.Bool)]
public static extern bool PostMessageW(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
'@

# Asks one of $running to quit the way `hootkey quit` does: it posts
# WM_APP + 2 to Hootkey's window. No Hootkey runs as administrator for it.
# Windows finds only this session's window, so a Hootkey in another
# session isn't asked, and the message goes only to one of $running.
function Send-Quit($running) {
    $window = [Hootkey.Install]::FindWindowW('HootkeyApp', [IntPtr]::Zero)
    if ($window -eq [IntPtr]::Zero) { return }
    [uint32]$owner = 0
    [void][Hootkey.Install]::GetWindowThreadProcessId($window, [ref]$owner)
    if ($owner -notin $running.Id) { return }
    if (-not [Hootkey.Install]::PostMessageW($window, 0x8002, [IntPtr]::Zero, [IntPtr]::Zero)) {
        $err = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
        Write-Warning "Couldn't ask Hootkey to quit (error $err), so it is stopped instead."
    }
}

# One run at a time: two would share the copy and the backup.
$lock = [Threading.Mutex]::new($false, 'Global\Hootkey.UiAccessInstall')
try {
    if (-not $lock.WaitOne(0)) { throw 'Another install is running. Run it again once that one ends.' }
} catch [Threading.AbandonedMutexException] {
    # A run that was killed held it. This run holds it now.
}
try {
    # A run that failed between Set-Installed's renames, and then couldn't
    # put the old build back, left it only as hootkey.exe.old. Put it back
    # before anything else, so it is back even if this run stops early.
    $backup = "$installed.old"
    if (-not (Test-Path -LiteralPath $installed) -and (Test-Path -LiteralPath $backup)) {
        Rename-Item -LiteralPath $backup (Split-Path $installed -Leaf)
        Write-Host "Put the old build back from $backup."
    }

    # 1. The certificate, read once, and the build. Only an end entity is
    # trusted: one that says it isn't a CA, so it can't sign other
    # certificates.
    foreach ($f in $exe, $cer) {
        if (-not (Test-Path $f)) { throw "No $f. Run scripts\win-uiaccess.ps1 first." }
    }
    $cert = Get-PfxCertificate -FilePath $cer
    $constraints = $cert.Extensions |
        Where-Object { $_ -is [Security.Cryptography.X509Certificates.X509BasicConstraintsExtension] }
    if (-not $constraints -or $constraints.CertificateAuthority) {
        throw "$($cert.Subject), $($cert.Thumbprint) doesn't say it isn't a CA, so it could sign other certificates. Make a new one with scripts\win-uiaccess.ps1 -NewCertificate."
    }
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
            Write-Host '  Not a CA: it can''t sign other certificates.'
            if ((Read-Host 'Trust it? (y/n)') -ne 'y') { throw 'Stopped; nothing changed.' }
            $store = [Security.Cryptography.X509Certificates.X509Store]::new('Root', 'LocalMachine')
            $store.Open('ReadWrite')
            try { $store.Add($cert) } finally { $store.Close() }
            $trusted = $true
        }

        # 4. Valid now, then replace the installed one. A Hootkey running
        # from this folder that doesn't quit in 10 s is stopped, as is one
        # in another user's session.
        Assert-Signed $staged 'Valid'
        $running = @(Get-Process hootkey -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $installed })
        if ($running.Count -gt 0) {
            Send-Quit $running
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
} finally {
    $lock.ReleaseMutex()
    $lock.Dispose()
}

Write-Host ''
Write-Host "Installed: $installed"
Write-Host "SHA-256:   $((Get-FileHash $installed -Algorithm SHA256).Hash)"
Write-Host ''
Write-Host 'Quit any other Hootkey, then start this one from a normal PowerShell:'
Write-Host "  Start-Process '$installed'"
