# What the calm gap saves on a page that ticks for nothing, and how late it
# makes a real change: the calm example (crates/hootkey-engine/examples) with
# the gap off and on, in mirrored order. Run it from PowerShell on the Windows
# host, with the machine unlocked and Hootkey not running:
#
#   .\scripts\calm-run.ps1 [-Minutes 4] [-Exe out\windows\calm.exe]
#
# It opens calm.html in an Edge window of its own (app mode, throwaway
# profile) on the primary monitor, over the middle of it, and closes that
# window at the end. It sends no input. While it runs it asks Windows not to
# sleep. Keep off the keyboard and mouse, and leave that window in view.
param([double]$Minutes = 4, [string]$Exe)
$ErrorActionPreference = 'Stop'

$repo = Split-Path $PSScriptRoot -Parent
if (-not $Exe) { $Exe = Join-Path $repo 'out\windows\calm.exe' }
$page = Join-Path $repo 'crates\hootkey-engine\examples\calm.html'
$edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
foreach ($f in $Exe, $page, $edge) { if (-not (Test-Path $f)) { throw "No $f." } }
if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The machine is locked.' }
if (Get-Process hootkey -ErrorAction SilentlyContinue) { throw 'Hootkey is running; quit it first (hootkey quit).' }

Add-Type -Namespace HootkeyCalm -Name Native -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint flags);
[DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
'@
[void][HootkeyCalm.Native]::SetThreadDpiAwarenessContext([IntPtr](-4))
Add-Type -AssemblyName System.Windows.Forms
$b = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea

$userData = Join-Path $env:TEMP ('hootkey-calm-' + [guid]::NewGuid().ToString('N'))
$url = ([uri]$page).AbsoluteUri
$seconds = [int]($Minutes * 60)
[void][HootkeyCalm.Native]::SetThreadExecutionState(2147483651) # system and display required
$window = $null
try {
    $window = Start-Process $edge -PassThru -ArgumentList @(
        "--app=$url", "--user-data-dir=`"$userData`"", '--no-first-run', '--no-default-browser-check',
        "--window-position=$($b.X + 200),$($b.Y + 120)", '--window-size=1100,800')
    Start-Sleep -Seconds 8
    foreach ($mode in 'off', 'on', 'on', 'off') {
        "=== calm gap $mode"
        $log = Join-Path $env:TEMP 'hootkey-calm-out.txt'
        $run = Start-Process $Exe -ArgumentList $mode, $seconds -WindowStyle Hidden -PassThru -RedirectStandardOutput $log
        try {
            & (Join-Path $PSScriptRoot 'idle-run.ps1') -Name calm -Minutes ($Minutes - 1) -SettleSeconds 15
            $run.WaitForExit()
        }
        finally { if (-not $run.HasExited) { Stop-Process -Id $run.Id } }
        Get-Content $log
    }
}
finally {
    [void][HootkeyCalm.Native]::SetThreadExecutionState(2147483648) # as before
    # Only the Edge processes of this run's own profile.
    Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" |
        Where-Object { $_.CommandLine -like "*$userData*" } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
    Start-Sleep -Seconds 2
    Remove-Item $userData -Recurse -Force -ErrorAction SilentlyContinue
}
