# What the calm gap saves on a page that ticks for nothing, and how late it
# makes a real change. Runs the calm example (crates/hootkey-engine/examples)
# once per case, in mirrored order, and reads its cycles with idle-run.ps1.
# A case is `off`, `on` (the default cap) or a cap in seconds. Run it from
# PowerShell on the Windows host:
#
#   .\scripts\calm-run.ps1 [-Minutes 3] [-Cases off,on,10] [-Once]
#       [-MinimizeAfter 0] [-Exe out\windows\calm.exe]
#
# -Once runs each case once, in the order given. -MinimizeAfter minimizes
# the page's window that many seconds after the calm example starts (0:
# never), to see what a hidden page that ticks costs.
#
# Each run has an Edge window of its own (throwaway profile) on calm.html, on
# a desktop of its own that is never shown. So nothing appears, no input is
# sent, Hootkey can be running, and the machine can be in use or locked. At
# the end its processes are stopped and the profile is deleted. While it
# runs it asks Windows not to sleep.
#
# A run's CPU depends on what else the machine is doing, so compare only
# cycles and counts, and look at the walks per minute first.
param([double]$Minutes = 3, [string[]]$Cases = @('off', 'on', '10'), [switch]$Once,
    [int]$MinimizeAfter = 0, [string]$Exe)
$ErrorActionPreference = 'Stop'

$repo = Split-Path $PSScriptRoot -Parent
if (-not $Exe) { $Exe = Join-Path $repo 'out\windows\calm.exe' }
$page = ([uri](Join-Path $repo 'crates\hootkey-engine\examples\calm.html')).AbsoluteUri
$edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
foreach ($f in $Exe, $edge) { if (-not (Test-Path $f)) { throw "No $f." } }

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class HootkeyDesk {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct STARTUPINFO { public int cb; public string r; public string desktop; public string title; public int x, y, cx, cy, ccx, ccy, fill, flags; public short show, r2; public IntPtr r3, i, o, e; }
    [StructLayout(LayoutKind.Sequential)]
    struct PROCINFO { public IntPtr process, thread; public int pid, tid; }
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)] public static extern IntPtr CreateDesktopW(string name, IntPtr dev, IntPtr mode, int flags, uint access, IntPtr sa);
    [DllImport("user32.dll")] public static extern bool CloseDesktop(IntPtr d);
    [DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint flags);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcessW(string app, System.Text.StringBuilder cmd, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr env, string dir, ref STARTUPINFO si, out PROCINFO pi);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    public static int Start(string cmd, string desktop, string dir) {
        var si = new STARTUPINFO(); si.cb = Marshal.SizeOf(si); si.desktop = "WinSta0\\" + desktop;
        PROCINFO pi;
        if (!CreateProcessW(null, new System.Text.StringBuilder(cmd), IntPtr.Zero, IntPtr.Zero, false, 0x08000000, IntPtr.Zero, dir, ref si, out pi))
            throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        CloseHandle(pi.thread); CloseHandle(pi.process);
        return pi.pid;
    }
}
'@

# Runs on the hidden desktop, where its EnumWindows sees only that desktop's
# windows: after a while, minimizes Edge's visible top-level windows there.
$minimizer = @'
param([int]$After)
Start-Sleep -Seconds $After
Add-Type -Namespace HootkeyMin -Name W -MemberDefinition @"
public delegate bool Each(IntPtr h, IntPtr l);
[DllImport("user32.dll")] public static extern bool EnumWindows(Each f, IntPtr l);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, System.Text.StringBuilder s, int n);
"@
$found = [System.Collections.Generic.List[IntPtr]]::new()
[void][HootkeyMin.W]::EnumWindows([HootkeyMin.W+Each]{
    param($h, $l)
    $c = New-Object System.Text.StringBuilder 64
    [void][HootkeyMin.W]::GetClassNameW($h, $c, 64)
    if ($c.ToString() -eq 'Chrome_WidgetWin_1' -and [HootkeyMin.W]::IsWindowVisible($h)) { $found.Add($h) }
    $true
}, [IntPtr]::Zero)
foreach ($h in $found) { [void][HootkeyMin.W]::ShowWindow($h, 6) } # SW_MINIMIZE
Start-Sleep -Seconds 1
'{0:HH:mm:ss}: minimized {1} of {2} windows' -f (Get-Date), @($found | Where-Object { [HootkeyMin.W]::IsIconic($_) }).Count, $found.Count
'@

# One run: mode 'off', or a cap in seconds ('' for the default).
function Invoke-Calm([string]$mode, [string]$cap) {
    $tag = [guid]::NewGuid().ToString('N')
    $profileDir = Join-Path $env:TEMP "hootkey-calm-$tag"
    $desk = "HootkeyCalm$tag"
    $log = Join-Path $env:TEMP "hootkey-calm-$tag.txt"
    $minScript = Join-Path $env:TEMP "hootkey-calm-$tag-min.ps1"
    $minLog = Join-Path $env:TEMP "hootkey-calm-$tag-min.txt"
    $seconds = [int]($Minutes * 60)
    $handle = [HootkeyDesk]::CreateDesktopW($desk, [IntPtr]::Zero, [IntPtr]::Zero, 0, 0x10000000, [IntPtr]::Zero) # GENERIC_ALL
    if ($handle -eq [IntPtr]::Zero) { throw 'CreateDesktop failed.' }
    try {
        [void][HootkeyDesk]::Start(("`"$edge`" --app=$page --user-data-dir=`"$profileDir`" --no-first-run --no-default-browser-check " +
            '--disable-backgrounding-occluded-windows --disable-features=CalculateNativeWinOcclusion --window-position=200,120 --window-size=1100,800'), $desk, $env:TEMP)
        Start-Sleep -Seconds 8
        $cmd = "cmd.exe /c `"`"$Exe`" $mode $seconds $cap > `"$log`" 2>&1`""
        $cmdPid = [HootkeyDesk]::Start($cmd, $desk, $env:TEMP)
        for ($i = 0; $i -lt 40 -and -not (Get-Process calm -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 250 }
        if (-not (Get-Process calm -ErrorAction SilentlyContinue)) { throw "calm didn't start: $(Get-Content $log -Raw -ErrorAction SilentlyContinue)" }
        if ($MinimizeAfter -gt 0) {
            $minimizer | Set-Content $minScript
            [void][HootkeyDesk]::Start(("cmd.exe /c `"powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$minScript`" " +
                "-After $MinimizeAfter > `"$minLog`" 2>&1`""), $desk, $env:TEMP)
            '  calm started {0:HH:mm:ss}; its page is to be minimized {1} s later' -f (Get-Date), $MinimizeAfter
        }
        & (Join-Path $PSScriptRoot 'idle-run.ps1') -Name calm -Minutes ($Minutes - 1) -SettleSeconds 15 |
            Select-Object -Skip 1 | ForEach-Object { "  $_" }
        Wait-Process -Id $cmdPid -Timeout ($seconds + 60) -ErrorAction SilentlyContinue
        if ($MinimizeAfter -gt 0) { Get-Content $minLog -ErrorAction SilentlyContinue | ForEach-Object { "  $_" } }
        Get-Content $log | ForEach-Object { "  $_" }
    }
    finally {
        Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" | Where-Object { $_.CommandLine -like "*$profileDir*" } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
        Get-CimInstance Win32_Process -Filter "Name='calm.exe'" | Where-Object { $_.CommandLine -like "*$Exe*" } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
        Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" | Where-Object { $_.CommandLine -like "*$minScript*" } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
        Start-Sleep -Seconds 2
        [void][HootkeyDesk]::CloseDesktop($handle)
        Remove-Item $profileDir, $log, $minScript, $minLog -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# Not $cases: PowerShell names ignore case, and -Cases holds only strings.
$runs = @($Cases | ForEach-Object {
    switch ($_) {
        'off' { [pscustomobject]@{ Mode = 'off'; Cap = '' } }
        'on' { [pscustomobject]@{ Mode = 'on'; Cap = '' } }
        default { [pscustomobject]@{ Mode = 'on'; Cap = "$([int]$_)" } }
    }
})
$order = if ($Once) { $runs } else { $runs + $runs[($runs.Count - 1)..0] }
[void][HootkeyDesk]::SetThreadExecutionState(2147483649) # system required
try {
    foreach ($c in $order) {
        '=== {0}{1}' -f $c.Mode, $(if ($c.Cap) { ", cap $($c.Cap) s" } elseif ($c.Mode -eq 'on') { ', default cap' })
        Invoke-Calm $c.Mode $c.Cap
    }
}
finally { [void][HootkeyDesk]::SetThreadExecutionState(2147483648) } # as before
