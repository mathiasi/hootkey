# A measured Hootkey run that needs nobody at the keyboard, for latency
# numbers such as those in docs/plans/M1.md. Run it from PowerShell on the
# Windows host, with the machine unlocked and Hootkey not running, after
# `scripts/win-build.sh --release`:
#
#   .\scripts\measure-run.ps1 [-PerCase 10] [-Exe <path>] [-DryRun]
#
# It starts `hootkey --measure`. Then, on each monitor, with the cursor in
# its middle (the cursor's monitor is the one `hootkey report` counts), it
# does -PerCase invokes with the window that was in front, with a File
# Explorer window of its own on C:\Windows, and with an InPrivate Edge
# window of its own on a long Wikipedia list. An invoke is two presses of
# Caps Lock: one shows the hints, the next cancels them, so nothing is ever
# clicked. If a press were ever missed, Caps Lock toggles twice and ends
# where it was. At the end it quits Hootkey, closes its own two windows,
# puts the cursor back, and prints `hootkey report` for this run.
#
# It moves and closes only windows that weren't there before it opened
# them. If one doesn't appear, it stops.
#
# -DryRun prints the monitors and what it would do, and does nothing.
#
# Keep off the keyboard and mouse while it runs: about 3 minutes at 10.
param([int]$PerCase = 10, [string]$Exe, [switch]$DryRun)
$ErrorActionPreference = 'Stop'

$repo = Split-Path $PSScriptRoot -Parent
if (-not $Exe) { $Exe = Join-Path $repo 'out\windows\hootkey.exe' }
$invokes = Join-Path $env:LOCALAPPDATA 'Hootkey\logs\invokes.jsonl'

Add-Type -Namespace HootkeyMeasure -Name Win -UsingNamespace System.Text, System.Collections.Generic -MemberDefinition @'
[DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
[DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int cx, int cy, uint flags);
[DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr w, uint msg, IntPtr wp, IntPtr lp);
[DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc, IntPtr lp);
[DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr w, StringBuilder s, int n);
[StructLayout(LayoutKind.Sequential)] public struct POINT { public int X; public int Y; }
delegate bool EnumProc(IntPtr w, IntPtr lp);

// The visible top-level windows of a class.
public static List<IntPtr> Visible(string cls) {
    var found = new List<IntPtr>();
    EnumWindows((w, lp) => {
        var s = new StringBuilder(256);
        GetClassNameW(w, s, s.Capacity);
        if (IsWindowVisible(w) && s.ToString() == cls) found.Add(w);
        return true;
    }, IntPtr.Zero);
    return found;
}
'@
Add-Type -AssemblyName System.Windows.Forms
# Physical pixels on every monitor, whatever its scale.
[void][HootkeyMeasure.Win]::SetThreadDpiAwarenessContext([IntPtr](-4))
$screens = [System.Windows.Forms.Screen]::AllScreens

if ($DryRun) {
    $screens | ForEach-Object { '{0}: {1}' -f $_.DeviceName, $_.Bounds }
    'Would do {0} invokes: {1} per window and monitor, 3 windows, {2} monitors, with {3}' -f
        ($PerCase * 3 * $screens.Count), $PerCase, $screens.Count, $Exe
    return
}

if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The machine is locked.' }
if (Get-Process hootkey -ErrorAction SilentlyContinue) { throw 'Hootkey is running; quit it first (hootkey quit).' }
if (-not (Test-Path $Exe)) { throw "No $Exe; build it first." }

function Press-CapsLock {
    [HootkeyMeasure.Win]::keybd_event(0x14, 0x3A, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 30
    [HootkeyMeasure.Win]::keybd_event(0x14, 0x3A, 2, [UIntPtr]::Zero)
}

# Starts a program and returns the window it opens: one of that class which
# wasn't there before. Never a window of yours.
function Open-Window([string]$class, [string]$file, [string[]]$arguments) {
    $before = [HootkeyMeasure.Win]::Visible($class)
    Start-Process -FilePath $file -ArgumentList $arguments
    for ($i = 0; $i -lt 60; $i++) {
        Start-Sleep -Milliseconds 250
        $new = @([HootkeyMeasure.Win]::Visible($class) | Where-Object { $before -notcontains $_ })
        if ($new.Count -eq 1) { return $new[0] }
        if ($new.Count -gt 1) { throw "$file opened $($new.Count) windows; can't tell which is ours." }
    }
    throw "$file opened no window of its own. (File Explorer may open folders in a tab: turn that off.)"
}

function Move-ToScreen([IntPtr]$window, $screen) {
    $b = $screen.WorkingArea
    $x = $b.X + [int]($b.Width * 0.1); $y = $b.Y + [int]($b.Height * 0.1)
    # Twice: moving to another scale resizes the window once it is there.
    foreach ($i in 1, 2) {
        [void][HootkeyMeasure.Win]::SetWindowPos($window, [IntPtr]::Zero, $x, $y,
            [int]($b.Width * 0.8), [int]($b.Height * 0.8), 0x0014) # no z-order, no activate
        Start-Sleep -Milliseconds 300
    }
    Start-Sleep -Seconds 2 # its walk
}

function Invoke-Rounds([string]$what, $window) {
    foreach ($s in $screens) {
        if ($window) { Move-ToScreen $window $s }
        [void][HootkeyMeasure.Win]::SetCursorPos($s.Bounds.X + [int]($s.Bounds.Width / 2),
            $s.Bounds.Y + [int]($s.Bounds.Height / 2))
        Start-Sleep -Milliseconds 300
        for ($i = 0; $i -lt $PerCase; $i++) {
            Press-CapsLock                      # hints up
            Start-Sleep -Milliseconds 400
            Press-CapsLock                      # the hotkey again cancels
            Start-Sleep -Milliseconds (Get-Random -Minimum 500 -Maximum 1000)
        }
        '{0} on {1}: {2} invokes' -f $what, $s.DeviceName, $PerCase
    }
}

$before = if (Test-Path $invokes) { @(Get-Content $invokes).Count } else { 0 }
$capsBefore = [console]::CapsLock
$cursor = New-Object HootkeyMeasure.Win+POINT
[void][HootkeyMeasure.Win]::GetCursorPos([ref]$cursor)
$ours = [System.Collections.Generic.List[IntPtr]]::new()
try {
    Start-Process -FilePath $Exe -ArgumentList '--measure' -WorkingDirectory $repo
    Start-Sleep -Seconds 4

    Invoke-Rounds 'Window in front'

    $explorer = Open-Window 'CabinetWClass' 'explorer.exe' @('C:\Windows')
    $ours.Add($explorer)
    Start-Sleep -Seconds 4
    Invoke-Rounds 'File Explorer' $explorer

    $edge = Open-Window 'Chrome_WidgetWin_1' 'msedge' @('--inprivate', '--new-window',
        'https://en.wikipedia.org/wiki/List_of_programming_languages')
    $ours.Add($edge)
    Start-Sleep -Seconds 8
    Invoke-Rounds 'Edge InPrivate' $edge
}
finally {
    & $Exe quit
    Start-Sleep -Seconds 2
    foreach ($w in $ours) { [void][HootkeyMeasure.Win]::PostMessageW($w, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) } # WM_CLOSE
    [void][HootkeyMeasure.Win]::SetCursorPos($cursor.X, $cursor.Y)
    if ([console]::CapsLock -ne $capsBefore) { Write-Warning 'Caps Lock changed: a press was missed.' }
}

$run = Join-Path $env:TEMP 'hootkey-measure-run.jsonl'
$lines = @(Get-Content $invokes)
# A full log is renamed to invokes.1.jsonl, and the next line starts a new one.
if ($lines.Count -lt $before) { $lines = @(Get-Content ([IO.Path]::ChangeExtension($invokes, '1.jsonl'))) + $lines }
$lines | Select-Object -Skip $before | Set-Content $run
& $Exe report $run | Out-String
Remove-Item $run
