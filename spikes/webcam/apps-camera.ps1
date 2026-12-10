# SPDX-License-Identifier: GPL-3.0-or-later
# Spike M: the Windows Camera app cases again, each with the app on the C920
# (docs/plans/M4.md, step 1). In apps-check.ps1 the app, finding the C920
# busy, switched to another camera and stayed on it, so most of its app cases
# weren't about the C920. Here every case first checks that the app's saved
# camera is the C920, and skips when it isn't. The run starts only when no
# app is streaming from a camera, by FrameServer's load.
#
# Hands-off, about 4 minutes: run it only with the user's OK, and not while
# the session is locked. Set the Camera app to the C920 first. From the
# repository root on Windows:
#
#   .\spikes\webcam\apps-camera.ps1
#
# Cases, in this order:
#   1. The Camera app first, then the spike, for each backend; shared mode
#      last, as it may break the app's stream.
#   2. The spike first in shared mode, then the Camera app.
#   3. The spike first with Media Foundation, then the Camera app. The app is
#      expected to switch cameras here, so this runs last.
#
# What it reads, as numbers and codes only:
# - whether the app holds the C920: a Media Foundation probe fails with
#   0xC00D3704 while another app streams from it, without disturbing that app
#   (apps-check.ps1's Chrome cases);
# - whether a stream flows: FrameServer's share of a core, from its cycle
#   counter in the system's process list, as the spike's cycles.rs reads it;
# - which camera the app saved: the USB vendor ID in its settings file;
# - any 0x........ error code in the app's window text, through UI Automation;
# - the spike's JSON lines.
# Nothing here saves or shows a frame; the Camera app shows its own preview
# while it's open.
param([string[]]$Backends = @('nokhwa', 'mf', 'winrt-exclusive', 'winrt-shared'), [string]$Size = '640x480',
    [string]$Device = 'C920', [string]$DeviceVid = '046D')
$ErrorActionPreference = 'Stop'

if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The session is locked (LogonUI is running): not running.' }
if (Get-Process WindowsCamera -ErrorAction SilentlyContinue) { throw 'The Camera app is already open; close it first.' }

$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$exe = Join-Path $root 'out\windows\webcam.exe'
if (-not (Test-Path $exe)) { throw "missing: $exe" }
$stamp = [DateTimeOffset]::Now.ToUnixTimeSeconds()
$logDir = Join-Path $root 'spikes\webcam\logs'
New-Item -ItemType Directory -Force $logDir | Out-Null
$log = Join-Path $logDir "apps-cam-$stamp.jsonl"
$settings = Join-Path $env:LOCALAPPDATA 'Packages\Microsoft.WindowsCamera_8wekyb3d8bbwe\Settings\settings.dat'

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
namespace HootkeyWebcam {
public static class Fs {
    [DllImport("ntdll.dll")] static extern int NtQuerySystemInformation(int cls, IntPtr buf, int len, out int ret);
    [DllImport("kernel32.dll")] static extern bool QueryThreadCycleTime(IntPtr h, out ulong c);
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentThread();
    [DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint flags);

    // A process's cycle counter from SystemProcessInformation (5), or -1.
    // On x64 CycleTime is at offset 24 and the PID at 80.
    public static long Cycles(long pid) {
        int len = 1 << 20;
        for (int tries = 0; tries < 8; tries++) {
            IntPtr buf = Marshal.AllocHGlobal(len);
            try {
                int ret;
                int st = NtQuerySystemInformation(5, buf, len, out ret);
                if (st == unchecked((int)0xC0000004)) { len = Math.Max(ret, len * 2) + 65536; continue; }
                if (st < 0) return -1;
                int off = 0;
                while (off + 88 <= len) {
                    if (Marshal.ReadInt64(buf, off + 80) == pid) return Marshal.ReadInt64(buf, off + 24);
                    int next = Marshal.ReadInt32(buf, off);
                    if (next == 0) return -1;
                    off += next;
                }
                return -1;
            } finally { Marshal.FreeHGlobal(buf); }
        }
        return -1;
    }

    // Cycles per second of a busy thread, the best of five tries of 200 ms.
    public static double Hz() {
        double best = 0;
        IntPtr t = GetCurrentThread();
        for (int i = 0; i < 5; i++) {
            ulong a, b;
            var sw = Stopwatch.StartNew();
            QueryThreadCycleTime(t, out a);
            while (sw.ElapsedMilliseconds < 200) { }
            QueryThreadCycleTime(t, out b);
            best = Math.Max(best, (b - a) / sw.Elapsed.TotalSeconds);
        }
        return best;
    }
}
}
'@

$freq = [Diagnostics.Stopwatch]::Frequency
function NowUs { [long]([Diagnostics.Stopwatch]::GetTimestamp() * 1000000.0 / $freq) }
function Log([hashtable]$o) {
    $o['at_us'] = NowUs
    ($o | ConvertTo-Json -Compress -Depth 6) | Add-Content -Encoding utf8 $log
}
function Say([string]$s) { Write-Host ('{0:HH:mm:ss} {1}' -f (Get-Date), $s) }
function Lines([string]$path) {
    if (-not (Test-Path $path)) { return @() }
    @(Get-Content $path | ForEach-Object { try { $_ | ConvertFrom-Json } catch { } })
}

$hz = [HootkeyWebcam.Fs]::Hz()
function FsPid { [long](Get-CimInstance Win32_Service -Filter "Name='FrameServer'").ProcessId }
# FrameServer's share of one core over a window, in percent. Windows stops
# the service when no app uses a camera: 'not running' then means no stream.
# 'changed' when it started, stopped or restarted within the window.
function FsLoad([double]$seconds) {
    $p0 = FsPid; $c0 = if ($p0) { [HootkeyWebcam.Fs]::Cycles($p0) } else { -1 }; $t0 = NowUs
    Start-Sleep -Milliseconds ([int]($seconds * 1000))
    $p1 = FsPid; $c1 = if ($p1) { [HootkeyWebcam.Fs]::Cycles($p1) } else { -1 }; $t1 = NowUs
    if (-not $p0 -and -not $p1) { return 'not running' }
    if ($p0 -ne $p1 -or $c0 -lt 0 -or $c1 -lt 0) { return 'changed' }
    [Math]::Round(100.0 * ($c1 - $c0) / $hz / (($t1 - $t0) / 1e6), 3)
}

# The USB vendor IDs in the Camera app's settings: the camera it opens next.
function SavedVid {
    try { $b = [IO.File]::ReadAllBytes($settings) } catch { return 'unreadable' }
    $m = [regex]::Matches([Text.Encoding]::Unicode.GetString($b), '(?i)VID_([0-9A-F]{4})&PID_[0-9A-F]{4}')
    $v = @($m | ForEach-Object { $_.Groups[1].Value.ToUpper() } | Select-Object -Unique)
    if ($v.Count -eq 0) { 'none' } else { $v -join ',' }
}

# Error codes in the Camera app's window text, and how many texts it has.
function CameraAppCodes {
    $ids = @(Get-Process WindowsCamera -ErrorAction SilentlyContinue).Id
    if (-not $ids) { return @{ running = $false } }
    $hosts = @($ids) + @(Get-Process ApplicationFrameHost -ErrorAction SilentlyContinue).Id
    $A = [System.Windows.Automation.AutomationElement]
    $scope = [System.Windows.Automation.TreeScope]
    $all = [System.Windows.Automation.Condition]::TrueCondition
    $codes = @(); $texts = 0
    foreach ($w in $A::RootElement.FindAll($scope::Children, $all)) {
        if ($hosts -notcontains $w.Current.ProcessId) { continue }
        $mine = $ids -contains $w.Current.ProcessId
        foreach ($e in $w.FindAll($scope::Descendants, $all)) {
            if (-not $mine -and $ids -notcontains $e.Current.ProcessId) { continue }
            $texts++
            foreach ($m in [regex]::Matches([string]$e.Current.Name, '0x[0-9A-Fa-f]{8}')) { $codes += $m.Value.ToUpper() }
        }
    }
    @{ running = $true; texts = $texts; codes = @($codes | Select-Object -Unique) }
}
function StartCameraApp { Start-Process 'microsoft.windows.camera:' }
function StopCameraApp { Get-Process WindowsCamera -ErrorAction SilentlyContinue | Stop-Process -Force }

# One Media Foundation open of the C920 with no retry. held: another app
# streams from it (0xC00D3704); ok: we got frames, so it was free.
function Probe([string]$tag) {
    $l = Join-Path $logDir "apps-cam-$stamp-$tag.jsonl"
    $r = & $exe probe --backend mf --device $Device --size 640x480 --retry-ms 0 --seconds 0.5 --log $l 2>$null |
        ForEach-Object { try { $_ | ConvertFrom-Json } catch { } } | Where-Object { $_.event -eq 'probe_result' }
    if (-not $r) { return @{ ok = $null; held = $null; errors = @() } }
    $errors = @($r.errors | ForEach-Object { "$($_.step) $($_.code)" })
    @{ ok = [bool]$r.ok; held = ((-not $r.ok) -and ($errors -contains 'read 0xC00D3704')); errors = $errors }
}

function StartSpike([string]$backend, [string]$case, [string[]]$extra) {
    $l = Join-Path $logDir "apps-cam-$stamp-$case.jsonl"
    $a = @('stream', '--backend', $backend, '--device', $Device, '--size', $Size, '--status-ms', '500', '--quiet', '--log', "`"$l`"") + $extra
    $p = Start-Process $exe -ArgumentList $a -PassThru -WindowStyle Hidden -WorkingDirectory $root
    @{ proc = $p; log = $l }
}
function WaitSpike($s, [string[]]$events, [double]$seconds) {
    $end = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $end) {
        $e = Lines $s.log | Where-Object { $events -contains $_.event } | Select-Object -First 1
        if ($e) { return $e }
        if ($s.proc.HasExited) { return $null }
        Start-Sleep -Milliseconds 250
    }
    $null
}
function WaitExit($s, [double]$seconds) {
    if (-not $s.proc.WaitForExit([int]($seconds * 1000))) { $s.proc.Kill(); Log @{ kind = 'spike_killed'; log = (Split-Path -Leaf $s.log) } }
}
# Stops a spike that reads until its stop file appears: 20 s to close, then killed.
function StopSpike($s, [string]$stop) {
    if (-not $s.proc.HasExited) { New-Item -ItemType File -Force $stop | Out-Null; WaitExit $s 20 }
    Remove-Item $stop -ErrorAction SilentlyContinue
}
# The spike's frames between QPC times a and b, from its status lines.
function FramesBetween([string]$path, [long]$a, [long]$b) {
    $st = @(Lines $path | Where-Object { $_.event -eq 'status' })
    $x = @($st | Where-Object { $_.at_us -le $a }); $y = @($st | Where-Object { $_.at_us -le $b })
    if (-not $x -or -not $y) { return $null }
    $y[-1].frames_in - $x[-1].frames_in
}
function SpikeLine([string]$path) {
    $ls = Lines $path
    $failed = $ls | Where-Object { $_.event -eq 'open_failed' } | Select-Object -First 1
    if ($failed) { return "open failed at $($failed.error.step) $($failed.error.code)" }
    $fr = $ls | Where-Object { $_.event -eq 'frames' } | Select-Object -First 1
    $errs = @($ls | Where-Object { $_.event -eq 'read_error' } | ForEach-Object { $_.error.code } | Select-Object -Unique)
    $notes = @($ls | Where-Object { $_.event -eq 'note' -and $_.what -notmatch 'stream tick' } | ForEach-Object { $_.what } | Select-Object -Unique)
    "opened, frames $($fr.frames_in), read errors $($fr.read_errors) $($errs -join ' '), notes [$($notes -join '; ')]"
}

function AppFirst([string]$b) {
    $case = "camera-app-first-$b"
    Say $case
    $vid = SavedVid
    if ($vid -ne $DeviceVid) { Log @{ kind = 'skipped'; case = $case; saved_vid = $vid }; Say "  skipped: the app's saved camera has vendor ID $vid"; return }
    StartCameraApp
    Start-Sleep 10
    $pre = Probe "$case-probe-before"
    Log @{ kind = 'case'; case = $case; step = 'app open'; probe = $pre; window = (CameraAppCodes) }
    if (-not $pre.held) {
        StopCameraApp
        Say "  skipped: the app doesn't hold the $($Device) (probe: ok $($pre.ok), $($pre.errors -join ' '))"
        Start-Sleep 3
        return
    }
    $load0 = FsLoad 3
    $s = StartSpike $b $case @('--seconds', '5')
    WaitExit $s 45
    $load1 = FsLoad 3
    Start-Sleep 5
    $load2 = FsLoad 3
    $post = Probe "$case-probe-after"
    $w = CameraAppCodes
    StopCameraApp
    Start-Sleep 3
    $after = SavedVid
    Log @{ kind = 'case'; case = $case; step = 'done'; fs_before = $load0; fs_after = $load1; fs_later = $load2
        probe_after = $post; window = $w; saved_vid_after = $after }
    Say "  spike: $(SpikeLine $s.log)"
    Say "  FrameServer % of a core: app alone $load0; 0-3 s after the spike $load1; 8-11 s after $load2"
    Say "  then: app holds the $($Device) $($post.held) (probe ok $($post.ok) $($post.errors -join ' ')); codes [$($w.codes -join ' ')]; saved camera vendor $after"
}

function SpikeFirst([string]$b) {
    $case = "$b-first-camera-app"
    Say $case
    $vid = SavedVid
    if ($vid -ne $DeviceVid) { Log @{ kind = 'skipped'; case = $case; saved_vid = $vid }; Say "  skipped: the app's saved camera has vendor ID $vid"; return }
    $stop = Join-Path $logDir "apps-cam-$stamp-$case.stop"
    $s = StartSpike $b $case @('--seconds', '0', '--stop-file', "`"$stop`"")
    # The spike reads until its stop file appears, so it's stopped however this ends.
    try {
        $first = WaitSpike $s @('first_frame', 'open_failed') 25
        if (-not $first -or $first.event -ne 'first_frame') { Say "  skipped: the spike didn't get a frame"; return }
        Start-Sleep 2
        $load0 = FsLoad 3
        $tApp = NowUs
        StartCameraApp
        Start-Sleep 10
        $load1 = FsLoad 3
        $w = CameraAppCodes
        StopCameraApp
        $tClosed = NowUs
        Start-Sleep 4
        $tEnd = NowUs
    } finally {
        StopSpike $s $stop
    }
    Start-Sleep 1
    $after = SavedVid
    $fApp = FramesBetween $s.log $tApp $tClosed
    $fAfter = FramesBetween $s.log $tClosed $tEnd
    Log @{ kind = 'case'; case = $case; step = 'done'; fs_spike_alone = $load0; fs_with_app = $load1; window = $w
        saved_vid_after = $after; spike_frames_app_open = $fApp; spike_frames_after_close = $fAfter
        app_open_s = [Math]::Round(($tClosed - $tApp) / 1e6, 1); after_close_s = [Math]::Round(($tEnd - $tClosed) / 1e6, 1) }
    Say "  spike: $(SpikeLine $s.log)"
    Say "  spike frames: $fApp while the app was open ($([Math]::Round(($tClosed - $tApp) / 1e6, 1)) s), $fAfter in the $([Math]::Round(($tEnd - $tClosed) / 1e6, 1)) s after it closed"
    Say "  FrameServer % of a core: spike alone $load0; with the app $load1; codes [$($w.codes -join ' ')]; saved camera vendor $after"
}

$vid = SavedVid
if ($vid -ne $DeviceVid) { throw "The Camera app's saved camera has vendor ID $vid, not the $($Device)'s $($DeviceVid): switch it to the $($Device) first." }
# No other app may be streaming from a camera: the shared-mode cases would
# stop its video. This is read without opening the camera, since an exclusive
# open would itself stop a shared-mode reader. Windows stops FrameServer when
# no app uses a camera. While it runs, a stream cost it at least 0.36% of a
# core in bench (n = 26), and no stream 0.017-0.034% (n = 2).
$base = FsLoad 3
if ($base -eq 'changed' -or ($base -is [double] -and $base -ge 0.15)) {
    throw "An app may be using a camera (FrameServer: $base % of a core): close it first."
}
Log @{ kind = 'start'; backends = $Backends; size = $Size; hz = $hz; fs_idle = $base; saved_vid = $vid }
Say "log $log; FrameServer idle: $base % of a core"

# Keep the display on and the machine awake while this runs; finally clears
# it. No setting changes. ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED.
[void][HootkeyWebcam.Fs]::SetThreadExecutionState([Convert]::ToUInt32('80000003', 16))
try {
    $order = @($Backends | Where-Object { $_ -ne 'winrt-shared' }) + @($Backends | Where-Object { $_ -eq 'winrt-shared' })
    foreach ($b in $order) {
        if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The session was locked: stopping.' }
        AppFirst $b
    }
    # Only the backends asked for, so -Backends can leave shared mode out.
    foreach ($b in @('winrt-shared', 'mf') | Where-Object { $Backends -contains $_ }) {
        if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The session was locked: stopping.' }
        SpikeFirst $b
    }
} finally {
    StopCameraApp
    # ES_CONTINUOUS alone: the display and the machine may sleep again.
    [void][HootkeyWebcam.Fs]::SetThreadExecutionState([Convert]::ToUInt32('80000000', 16))
    Log @{ kind = 'end'; saved_vid = (SavedVid) }
    Say "done; the app's saved camera now has vendor ID $(SavedVid)"
}
