# SPDX-License-Identifier: GPL-3.0-or-later
# Spike M's sharing check with real apps (docs/plans/M4.md, step 1). It is
# hands-off, about 6 minutes: run it only with the user's OK, and not while
# the session is locked. From the repository root on Windows:
#
#   .\spikes\webcam\apps-check.ps1 [-Backends nokhwa,mf,winrt-exclusive,winrt-shared] [-Size 640x480]
#
# For each backend, three cases:
#   1. The spike reads the C920. The Windows Camera app opens, and is closed;
#      then a local page in a separate Chrome calls getUserMedia, and is closed.
#   2. The Camera app first, then the spike.
#   3. The page in Chrome first, then the spike.
#
# What it records, as numbers and error codes only:
# - the spike's JSON lines: open errors, frames, notes;
# - the page's reports, through `webcam serve` on 127.0.0.1: opened or the
#   error's name, frames counted;
# - the Camera app: whether Windows counts it as using a camera (the
#   CapabilityAccessManager's LastUsedTimeStart/Stop for its package), and
#   any 0x........ error code in its window's text, read through UI
#   Automation. Only the codes are logged.
#
# First it checks that no app is streaming from a camera, by FrameServer's
# load, then that the Camera app uses the C920, and stops if not.
#
# The Chrome is a separate instance with a throwaway profile in %TEMP%,
# started with --use-fake-ui-for-media-stream so it doesn't ask for the
# camera, and only that instance is closed. The Camera app must already be
# set to the C920: it opens the camera it used last. Nothing here saves or
# shows a frame; the Camera app shows its own preview while it's open.
param([string[]]$Backends = @('nokhwa', 'mf', 'winrt-exclusive', 'winrt-shared'), [string]$Size = '640x480',
    [string]$Device = 'C920', [int]$AppSeconds = 8)
$ErrorActionPreference = 'Stop'

if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The session is locked (LogonUI is running): not running.' }

$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$exe = Join-Path $root 'out\windows\webcam.exe'
$chrome = Join-Path $env:ProgramFiles 'Google\Chrome\Application\chrome.exe'
foreach ($f in $exe, $chrome) { if (-not (Test-Path $f)) { throw "missing: $f" } }
$stamp = [DateTimeOffset]::Now.ToUnixTimeSeconds()
$logDir = Join-Path $root 'spikes\webcam\logs'
New-Item -ItemType Directory -Force $logDir | Out-Null
$log = Join-Path $logDir "apps-$stamp.jsonl"
$pageLog = Join-Path $logDir "apps-$stamp-page.jsonl"
$profileDir = Join-Path ([IO.Path]::GetTempPath()) "hootkey-webcam-chrome-$stamp"

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -Namespace HootkeyWebcam -Name Native -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint flags);
'@

$freq = [Diagnostics.Stopwatch]::Frequency
# QPC microseconds, as the spike's own `at_us`.
function NowUs { [long]([Diagnostics.Stopwatch]::GetTimestamp() * 1000000.0 / $freq) }
function Log([hashtable]$o) {
    $o['at_us'] = NowUs
    ($o | ConvertTo-Json -Compress -Depth 6) | Add-Content -Encoding utf8 $log
}
function Say([string]$s) { Write-Host ('{0:HH:mm:ss} {1}' -f (Get-Date), $s) }

$consent = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam\Microsoft.WindowsCamera_8wekyb3d8bbwe'
function CameraAppState {
    $p = Get-ItemProperty $consent -ErrorAction SilentlyContinue
    $start = [long]$p.LastUsedTimeStart
    $stop = [long]$p.LastUsedTimeStop
    @{ last_start = $start; last_stop = $stop; in_use = ($start -gt 0 -and ($stop -eq 0 -or $stop -lt $start))
        running = [bool](Get-Process WindowsCamera -ErrorAction SilentlyContinue) }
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

function StartChrome([string]$query) {
    $a = @("--user-data-dir=`"$profileDir`"", '--use-fake-ui-for-media-stream', '--no-first-run',
        '--no-default-browser-check', '--disable-sync', '--new-window', "http://127.0.0.1:$port/$query")
    $script:chromeProc = Start-Process -FilePath $chrome -ArgumentList $a -PassThru
    $script:chromeProc
}
# Ends our Chrome instance and its children, and nothing else.
function StopChrome($p) {
    # A Chrome that already exited is fine. Under Windows PowerShell 5.1 with
    # ErrorActionPreference Stop, taskkill's "not found" on stderr would throw
    # and cut the cleanup short, so it's caught.
    if ($p -and -not $p.HasExited) { try { & taskkill.exe /PID $p.Id /T /F 2>&1 | Out-Null } catch { } }
    if ($p -and $script:chromeProc -and $p.Id -eq $script:chromeProc.Id) { $script:chromeProc = $null }
}
$script:chromeProc = $null
# A spike that reads until its stop file appears, while one does: @{ s; stop }.
$script:reading = $null

function Lines([string]$path) {
    if (-not (Test-Path $path)) { return @() }
    @(Get-Content $path | ForEach-Object { try { $_ | ConvertFrom-Json } catch { } })
}
function WaitPage([string]$case, [string[]]$phases, [double]$seconds) {
    $end = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $end) {
        $e = Lines $pageLog | Where-Object { $_.data.case -eq $case -and $phases -contains $_.data.phase } | Select-Object -First 1
        if ($e) { return $e }
        Start-Sleep -Milliseconds 250
    }
    $null
}

function StartSpike([string]$backend, [string]$case, [string[]]$extra) {
    $l = Join-Path $logDir "apps-$stamp-$case.jsonl"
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

if (Get-Process WindowsCamera -ErrorAction SilentlyContinue) { throw 'The Camera app is already open; close it first.' }
# No other app may be streaming from a camera: shared mode's cases would stop
# its video. This is read without opening the camera, since an exclusive open
# would itself stop a shared-mode reader. Windows stops FrameServer when no
# app uses a camera. While it runs, a stream cost it at least 0.36% of a core
# in bench (n = 26), and no stream 0.017-0.034% (n = 2).
$fs = & $exe frameserver --seconds 3 2>$null |
    ForEach-Object { try { $_ | ConvertFrom-Json } catch { } } | Where-Object { $_.event -eq 'frameserver' }
if (-not $fs) { throw "Couldn't read FrameServer's load." }
$fsPct = $fs.cycles.frameserver_pct
if ($fs.running -and -not ($null -ne $fsPct -and $fsPct -lt 0.15)) {
    throw "An app may be using a camera (FrameServer: $(if ($null -ne $fsPct) { "$([Math]::Round($fsPct, 3)) % of a core" } else { 'started or stopped meanwhile' })): close it first."
}

# The page server.
$serve = Start-Process $exe -ArgumentList @('serve', '--log', "`"$pageLog`"") -PassThru -WindowStyle Hidden -WorkingDirectory $root
$port = $null
for ($i = 0; $i -lt 40 -and -not $port; $i++) {
    Start-Sleep -Milliseconds 250
    $port = (Lines $pageLog | Where-Object { $_.event -eq 'serving' } | Select-Object -First 1).port
}
if (-not $port) { Stop-Process -Id $serve.Id -Force -ErrorAction SilentlyContinue; throw 'webcam serve did not start' }
Log @{ kind = 'start'; backends = $Backends; size = $Size; port = $port }
Say "serving the page on port $port; log $log"

# Keep the display on and the machine awake while this runs; finally clears
# it. No setting changes. ES_CONTINUOUS | ES_DISPLAY_REQUIRED |
# ES_SYSTEM_REQUIRED; a bare 0x80000003 is a negative Int32 here.
[void][HootkeyWebcam.Native]::SetThreadExecutionState([Convert]::ToUInt32('80000003', 16))
try {
    # Once: let the throwaway profile see camera names.
    $c = StartChrome '?setup=1&case=setup'
    $r = WaitPage 'setup' @('setup done', 'error') 30
    Log @{ kind = 'chrome_setup'; result = $r.data }
    StopChrome $c
    Start-Sleep 3
    if (-not $r -or $r.data.phase -ne 'setup done') { throw 'the page could not list the cameras' }

    # Is the Camera app on the C920? While it streams from it, a Media
    # Foundation open of the C920 fails at its first read with 0xC00D3704,
    # which doesn't disturb the app (pair runs). Only that error says so: a
    # frame means the app uses another camera, and any other error, say the
    # C920 not found, says nothing about the app.
    StartCameraApp
    Start-Sleep 10
    $pr = & $exe probe --backend mf --device $Device --size 640x480 --retry-ms 0 --seconds 0.5 2>$null |
        ForEach-Object { try { $_ | ConvertFrom-Json } catch { } } | Where-Object { $_.event -eq 'probe_result' }
    $state = CameraAppState
    StopCameraApp
    $prErrors = @($pr.errors | ForEach-Object { "$($_.step) $($_.code)" })
    Log @{ kind = 'precheck'; probe_ok = $pr.ok; probe_errors = $prErrors; state = $state }
    Start-Sleep 3
    if (-not $pr) { throw "The probe of the $($Device) gave no result." }
    if ($pr.ok) { throw "The Camera app isn't using the $($Device): switch it to the $($Device) and run again." }
    if ($prErrors -notcontains 'read 0xC00D3704') {
        throw "Couldn't tell whether the Camera app holds the $($Device) (probe: $($prErrors -join ' ')): check that it's plugged in."
    }
    # The ConsentStore's usage times are logged but not checked: on this
    # machine they stopped updating (no app has an entry from this week, and
    # the spike none at all), so in_use reads false even while the app streams.

    foreach ($b in $Backends) {
        if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The session was locked: stopping.' }

        # 1. The spike first, then each app.
        $case = "$b-first"
        Say $case
        $stop = Join-Path $logDir "apps-$stamp-$case.stop"
        $s = StartSpike $b $case @('--seconds', '0', '--stop-file', "`"$stop`"")
        $script:reading = @{ s = $s; stop = $stop }
        $first = WaitSpike $s @('first_frame', 'open_failed') 25
        Log @{ kind = 'case'; case = $case; step = 'spike reading'; first = $first.event }
        Start-Sleep 2
        $before = CameraAppState
        Log @{ kind = 'case'; case = $case; step = 'camera app start'; state = $before }
        StartCameraApp
        Start-Sleep $AppSeconds
        Log @{ kind = 'case'; case = $case; step = 'camera app checked'; state = (CameraAppState); window = (CameraAppCodes) }
        StopCameraApp
        Log @{ kind = 'case'; case = $case; step = 'camera app closed' }
        Start-Sleep 3
        $pc = "$case-chrome"
        Log @{ kind = 'case'; case = $case; step = 'chrome start'; page_case = $pc }
        $c = StartChrome "?case=$pc"
        $r = WaitPage $pc @('first frame', 'error') 15
        Start-Sleep ([Math]::Max(1, $AppSeconds - 4))
        Log @{ kind = 'case'; case = $case; step = 'chrome checked'; result = $r.data }
        StopChrome $c
        Log @{ kind = 'case'; case = $case; step = 'chrome closed' }
        Start-Sleep 3
        StopSpike $s $stop
        $script:reading = $null
        Log @{ kind = 'case'; case = $case; step = 'spike stopped' }
        Start-Sleep 2

        # 2. The Camera app first, then the spike.
        $case = "camera-app-first-$b"
        Say $case
        StartCameraApp
        Start-Sleep 10
        Log @{ kind = 'case'; case = $case; step = 'camera app open'; state = (CameraAppState); window = (CameraAppCodes) }
        $s = StartSpike $b $case @('--seconds', '5')
        WaitExit $s 45
        Log @{ kind = 'case'; case = $case; step = 'spike done'; state = (CameraAppState); window = (CameraAppCodes) }
        StopCameraApp
        Log @{ kind = 'case'; case = $case; step = 'camera app closed' }
        Start-Sleep 3

        # 3. The page in Chrome first, then the spike.
        $case = "chrome-first-$b"
        Say $case
        $c = StartChrome "?case=$case"
        $r = WaitPage $case @('first frame', 'error') 15
        Log @{ kind = 'case'; case = $case; step = 'chrome open'; result = $r.data }
        Start-Sleep 2
        $s = StartSpike $b $case @('--seconds', '5')
        WaitExit $s 45
        Start-Sleep 2
        Log @{ kind = 'case'; case = $case; step = 'spike done' }
        StopChrome $c
        Log @{ kind = 'case'; case = $case; step = 'chrome closed' }
        Start-Sleep 3
    }
} finally {
    # Whatever stopped the run: the spike reading until told, our Chrome, the
    # Camera app and the page server. Chrome goes before its profile.
    if ($script:reading) { StopSpike $script:reading.s $script:reading.stop }
    StopChrome $script:chromeProc
    StopCameraApp
    Stop-Process -Id $serve.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep 2
    Remove-Item -Recurse -Force $profileDir -ErrorAction SilentlyContinue
    # ES_CONTINUOUS alone: the display and the machine may sleep again.
    [void][HootkeyWebcam.Native]::SetThreadExecutionState([Convert]::ToUInt32('80000000', 16))
    Log @{ kind = 'end' }
    Say 'done'
}
