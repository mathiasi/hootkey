# What the calm gap saves on a page that ticks for nothing, and how late it
# makes a real change. Runs the calm example (crates/hootkey-engine/examples)
# with the gap off, at its default, and at other caps, in mirrored order, and
# reads its cycles with idle-run.ps1. Run it from PowerShell on the Windows
# host:
#
#   .\scripts\calm-run.ps1 [-Minutes 3] [-Caps 3] [-Exe out\windows\calm.exe]
#
# Each run has an Edge window of its own (throwaway profile) on calm.html, on
# a desktop of its own that is never shown. So nothing appears, no input is
# sent, Hootkey can be running, and the machine can be in use or, in
# principle, locked (not tried). At the end its processes are stopped and
# the profile is deleted. While it runs it asks Windows not to sleep.
#
# A run's CPU depends on what else the machine is doing, so compare only
# cycles and counts, and look at the walks per minute first.
param([double]$Minutes = 3, [int[]]$Caps = @(3), [string]$Exe)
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

# One run: mode 'off', or a cap in seconds ('' for the default).
function Invoke-Calm([string]$mode, [string]$cap) {
    $tag = [guid]::NewGuid().ToString('N')
    $profileDir = Join-Path $env:TEMP "hootkey-calm-$tag"
    $desk = "HootkeyCalm$tag"
    $log = Join-Path $env:TEMP "hootkey-calm-$tag.txt"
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
        & (Join-Path $PSScriptRoot 'idle-run.ps1') -Name calm -Minutes ($Minutes - 1) -SettleSeconds 15 |
            Select-Object -Skip 1 | ForEach-Object { "  $_" }
        Wait-Process -Id $cmdPid -Timeout ($seconds + 60) -ErrorAction SilentlyContinue
        Get-Content $log | ForEach-Object { "  $_" }
    }
    finally {
        Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" | Where-Object { $_.CommandLine -like "*$profileDir*" } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
        Get-CimInstance Win32_Process -Filter "Name='calm.exe'" | Where-Object { $_.CommandLine -like "*$Exe*" } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
        Start-Sleep -Seconds 2
        [void][HootkeyDesk]::CloseDesktop($handle)
        Remove-Item $profileDir, $log -Recurse -Force -ErrorAction SilentlyContinue
    }
}

$cases = @([pscustomobject]@{ Mode = 'off'; Cap = '' }, [pscustomobject]@{ Mode = 'on'; Cap = '' }) +
    @($Caps | ForEach-Object { [pscustomobject]@{ Mode = 'on'; Cap = "$_" } })
$order = $cases + $cases[($cases.Count - 1)..0]
[void][HootkeyDesk]::SetThreadExecutionState(2147483649) # system required
try {
    foreach ($c in $order) {
        '=== {0}{1}' -f $c.Mode, $(if ($c.Cap) { ", cap $($c.Cap) s" } elseif ($c.Mode -eq 'on') { ', default cap' })
        Invoke-Calm $c.Mode $c.Cap
    }
}
finally { [void][HootkeyDesk]::SetThreadExecutionState(2147483648) } # as before
