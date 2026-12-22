# SPDX-License-Identifier: GPL-3.0-or-later
# M4's toggle check (docs/plans/M4.md, the done table and step 8): the
# camera is never opened while it's off; switched on from the tray, gaze
# has its first estimate within 3 s; switched off or paused, the camera is
# released within 1 s, so its light goes off and another app can open it,
# and the gaze thread uses no cycles. Run it from PowerShell 7 on the
# Windows host, at the desk, with Hootkey running, a calibration that fits,
# the camera switched off in the tray, and no other app using the camera:
#
#   .\scripts\gaze-toggle.ps1 [-Rounds 2] [-Camera <name>] [-Probe <webcam.exe>]
#       [-Out <file.txt>]
#
# -Camera is a part of the camera's name for the probe: by default that of
# the calibration's camera, which is the one gaze reads.
#
# It tells you what to click in the tray and watches hootkey.log for each
# click's line, so every time is from the click:
#   - With the camera off, a probe opens the camera and reads a frame: it
#     couldn't if Hootkey held it.
#   - Each round: "Camera" on, then off; on again, "Pause hints", "Pause
#     hints" again to resume, then "Camera" off.
#   - Each on: the click to gaze's first estimate (bar: 3 s), with the camera
#     opening and its first frame on the way. Look at your monitors, as a
#     face is needed.
#   - Each off and each pause: the click to gaze closing the camera (bar:
#     1 s); the click to the probe, started at the click, reading a frame;
#     whether you saw the light go off within about a second; and the gaze
#     thread's cycles over the next 5 s (bar: none).
#
# The probe is Spike M's (`spikes/webcam`, `webcam probe`): Media Foundation
# with exclusive use, as a call app opens the camera, trying every 50 ms
# for up to 5 s. Without -Probe it's built in spikes\webcam\target\release.
# Its frames are checked and dropped, never saved.
#
# It reads hootkey.log and the gaze thread's cycle counter, and writes only
# its results: times, counts and your answers.

#Requires -Version 7.0

param(
    [int]$Rounds = 2,
    [string]$Camera,
    [string]$Probe,
    [string]$Out
)
$ErrorActionPreference = 'Stop'

$repo = Split-Path $PSScriptRoot -Parent
$logs = Join-Path $env:LOCALAPPDATA 'Hootkey\logs'
$config = Join-Path $env:APPDATA 'Hootkey\config.toml'
$calibration = Join-Path $env:APPDATA 'Hootkey\gaze.json'
if (-not $Out) { $Out = Join-Path $env:TEMP ('hootkey-gaze-toggle-{0:yyyyMMdd-HHmmss}.txt' -f (Get-Date)) }

Add-Type -Namespace HootkeyToggle -Name Native -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern IntPtr OpenThread(uint access, bool inherit, uint id);
[DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
[DllImport("kernelbase.dll")] public static extern int GetThreadDescription(IntPtr h, out IntPtr text);
[DllImport("kernel32.dll")] public static extern IntPtr LocalFree(IntPtr p);
[DllImport("kernel32.dll")] public static extern bool QueryThreadCycleTime(IntPtr h, out ulong c);
'@

# --- Preconditions ---------------------------------------------------------

$hootkey = @(Get-Process hootkey -ErrorAction SilentlyContinue)
if ($hootkey.Count -ne 1) { throw "$($hootkey.Count) Hootkeys are running; the check needs one." }
$hootkey = $hootkey[0]
if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The machine is locked.' }
if (-not (Test-Path $calibration)) { throw "No calibration ($calibration): calibrate from the tray first." }
$gazeLine = Get-Content $config -ErrorAction SilentlyContinue | Where-Object { $_ -match '^\s*"?gaze"?\s*=' } | Select-Object -First 1
if ($gazeLine -match '=\s*["'']on["'']') { throw 'The camera is on: switch it off from the tray ("Camera") first.' }
if (-not $Camera) {
    # gaze.json has its ID, `\\?\usb#vid_...#...#{...}\global`: the device's
    # instance ID, with # for \, between the prefix and the interface's class.
    $cameraId = (Get-Content $calibration -Raw | ConvertFrom-Json).camera
    $instance = $cameraId -replace '^\\\\\?\\' -replace '#\{[^}]*\}.*$' -replace '#', '\'
    $Camera = (Get-PnpDevice -InstanceId $instance -ErrorAction SilentlyContinue).FriendlyName
    if (-not $Camera) { throw "Windows knows no name for the calibration's camera ($cameraId): give it with -Camera." }
}
if (-not $Probe) {
    $Probe = Join-Path $repo 'spikes\webcam\target\release\webcam.exe'
    if (-not (Test-Path $Probe)) {
        'Building Spike M''s probe (spikes\webcam)...'
        & cargo build --release --locked --quiet --manifest-path (Join-Path $repo 'spikes\webcam\Cargo.toml')
        if ($LASTEXITCODE) { throw 'The probe didn''t build.' }
    }
}
if (-not (Test-Path $Probe)) { throw "No $Probe." }

# --- hootkey.log -----------------------------------------------------------

# The newest log; Hootkey starts a new one each day, by UTC.
function Log-File { (Get-ChildItem $logs -Filter 'hootkey.*.log' | Sort-Object Name | Select-Object -Last 1).FullName }
$tail = @{ File = $null; Offset = [long]0; Rest = '' }
function Log-Length([string]$file) {
    $fs = [IO.File]::Open($file, 'Open', 'Read', 'ReadWrite')
    try { $fs.Length } finally { $fs.Dispose() }
}
function Tail-Start {
    $tail.File = Log-File
    $tail.Offset = Log-Length $tail.File
    $tail.Rest = ''
}
# The lines written since the last call, each with its time.
function Tail-Lines {
    $file = Log-File
    if ($file -ne $tail.File) { $tail.File = $file; $tail.Offset = 0; $tail.Rest = '' }
    $fs = [IO.File]::Open($tail.File, 'Open', 'Read', 'ReadWrite')
    try {
        if ($fs.Length -lt $tail.Offset) { $tail.Offset = 0; $tail.Rest = '' }
        [void]$fs.Seek($tail.Offset, 'Begin')
        $bytes = [byte[]]::new($fs.Length - $tail.Offset)
        $n = $fs.Read($bytes, 0, $bytes.Length)
        $tail.Offset += $n
    } finally { $fs.Dispose() }
    $text = $tail.Rest + [Text.Encoding]::UTF8.GetString($bytes, 0, $n)
    $parts = @($text -split "`n")
    $tail.Rest = $parts[-1]
    # Only whole lines; 0..-1 isn't empty in PowerShell.
    $whole = if ($parts.Count -gt 1) { $parts[0..($parts.Count - 2)] } else { @() }
    foreach ($line in $whole) {
        if ($line -match '^(\S+)\s+\w+\s+\S+: (.*)$') {
            [pscustomobject]@{ Time = [DateTimeOffset]::Parse($Matches[1]); Text = $Matches[2].TrimEnd() }
        }
    }
}
$seen = [System.Collections.Generic.List[object]]::new()
# The first line since the last Tail-Start that matches, waiting up to ms.
function Wait-Line([string]$pattern, [int]$ms) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        foreach ($l in Tail-Lines) { $seen.Add($l) }
        $hit = $seen | Where-Object { $_.Text -match $pattern } | Select-Object -First 1
        if ($hit) { return $hit }
        Start-Sleep -Milliseconds 15
    } while ($clock.ElapsedMilliseconds -lt $ms)
    $null
}
function Expect-Click([string]$what, [string]$pattern) {
    Tail-Start
    $seen.Clear()
    Write-Host ''
    Write-Host $what -ForegroundColor Cyan
    $click = Wait-Line $pattern 180000
    if (-not $click) { throw "No line in hootkey.log for that within 3 minutes." }
    $click
}
function Ms($from, $to) { if ($from -and $to) { [math]::Round(($to.Time - $from.Time).TotalMilliseconds) } else { $null } }
function Field($line, [string]$name) { if ($line -and $line.Text -match "\b$name=(\d+)") { [int]$Matches[1] } else { $null } }

# --- The probe -------------------------------------------------------------

# Started before the click, ready to try the camera as soon as it's told.
function Start-Probe {
    $si = [Diagnostics.ProcessStartInfo]::new($Probe)
    foreach ($a in 'probe', '--backend', 'mf', '--device', $Camera, '--size', '640x480', '--wait-go', '--retry-ms', '5000', '--seconds', '0') {
        $si.ArgumentList.Add($a)
    }
    $si.UseShellExecute = $false
    $si.RedirectStandardInput = $true
    $si.RedirectStandardOutput = $true
    $si.RedirectStandardError = $true
    $si.WorkingDirectory = Join-Path $repo 'spikes\webcam'
    $p = [Diagnostics.Process]::Start($si)
    $ready = $p.StandardOutput.ReadLineAsync()
    if (-not $ready.Wait(15000) -or $ready.Result -notmatch 'probe_ready') {
        try { $p.Kill() } catch { }
        throw "The probe didn't get ready: $($ready.Result) $($p.StandardError.ReadToEnd())"
    }
    $p
}
# Tells it to go, and gives its result, with the time it was told. Callers
# keep it in $ran, not $probe: PowerShell ignores case, and $Probe is the path.
function Run-Probe($p) {
    $told = [DateTimeOffset]::UtcNow
    $p.StandardInput.WriteLine('go')
    $p.StandardInput.Flush()
    $result = $null
    while ($null -ne ($line = $p.StandardOutput.ReadLine())) {
        if ($line -match 'probe_result|probe_stuck') { $result = $line | ConvertFrom-Json; break }
    }
    if (-not $p.WaitForExit(20000)) { try { $p.Kill() } catch { } }
    [pscustomobject]@{ Told = $told; Result = $result }
}

# --- The gaze thread's cycles ----------------------------------------------

function Gaze-Thread {
    $hootkey.Refresh()
    foreach ($t in $hootkey.Threads) {
        $h = [HootkeyToggle.Native]::OpenThread(0x0800, $false, $t.Id) # query limited
        if ($h -eq [IntPtr]::Zero) { continue }
        $text = [IntPtr]::Zero
        [void][HootkeyToggle.Native]::GetThreadDescription($h, [ref]$text)
        $name = if ($text -ne [IntPtr]::Zero) { [Runtime.InteropServices.Marshal]::PtrToStringUni($text) } else { '' }
        [void][HootkeyToggle.Native]::LocalFree($text)
        if ($name -eq 'gaze') { return $h }
        [void][HootkeyToggle.Native]::CloseHandle($h)
    }
    [IntPtr]::Zero
}
function Gaze-Cycles([int]$seconds) {
    $h = Gaze-Thread
    if ($h -eq [IntPtr]::Zero) { return $null }
    try {
        $a = [uint64]0; $b = [uint64]0
        [void][HootkeyToggle.Native]::QueryThreadCycleTime($h, [ref]$a)
        Start-Sleep -Seconds $seconds
        [void][HootkeyToggle.Native]::QueryThreadCycleTime($h, [ref]$b)
        $b - $a
    } finally { [void][HootkeyToggle.Native]::CloseHandle($h) }
}

# --- The check -------------------------------------------------------------

$results = [System.Collections.Generic.List[object]]::new()
function Note($what, $ms, $bar, [string]$extra) {
    $ok = if ($null -eq $bar) { $null } elseif ($null -eq $ms) { $false } else { $ms -le $bar }
    $results.Add([pscustomobject]@{ What = $what; Ms = $ms; Bar = $bar; Ok = $ok; Extra = $extra })
    Write-Host ('  {0}: {1}{2}{3}' -f $what, $(if ($null -ne $ms) { "$ms ms" } else { 'none' }),
        $(if ($null -ne $bar) { " (bar $bar ms: $(if ($ok) { 'ok' } else { 'MISSED' }))" }), $(if ($extra) { "; $extra" }))
}

function On([string]$label) {
    $click = Expect-Click "Click ""Camera"" in Hootkey's tray menu to switch it on, then look at your monitors." 'gaze: switched from the tray.*\bon=true'
    $estimate = Wait-Line 'gaze has its first estimate since opening the camera' 20000
    $opening = $seen | Where-Object { $_.Text -match 'gaze: opening' } | Select-Object -First 1
    $reading = $seen | Where-Object { $_.Text -match 'gaze is reading' } | Select-Object -First 1
    Note "$label, click to the camera opening" (Ms $click $opening) $null
    Note "$label, click to the first frame" (Ms $click $reading) $null
    Note "$label, click to the first estimate" (Ms $click $estimate) 3000
}

function Release([string]$label, [string]$what, [string]$pattern) {
    $p = Start-Probe
    try {
        $click = Expect-Click $what $pattern
        $ran = Run-Probe $p
    } finally { if (-not $p.HasExited) { try { $p.Kill() } catch { } } }
    $closed = Wait-Line 'gaze closed the camera' 10000
    Note "$label, click to the camera closed" (Ms $click $closed) 1000 $(if ($closed) { 'close_ms {0}' -f (Field $closed 'close_ms') })
    $r = $ran.Result
    if ($r -and $r.ok) {
        # The probe's own clock (QPC microseconds) from its "go".
        $toGo = ($ran.Told - $click.Time).TotalMilliseconds
        $attempt = [math]::Round($toGo + ($r.attempt_us - $r.go_us) / 1000)
        $frame = [math]::Round($toGo + ($r.first_frame_us - $r.go_us) / 1000)
        Note "$label, click to the probe's open that read a frame" $attempt $null ('{0} tries; its first frame at {1} ms' -f $r.attempts, $frame)
    } else {
        Note "$label, the probe reading a frame" $null 0 $(if ($r) { ($r | ConvertTo-Json -Compress -Depth 4) } else { 'no result' })
    }
    $light = Read-Host '  Did the camera''s light go off within about a second of your click? (y/n)'
    $results.Add([pscustomobject]@{ What = "$label, the light off within about 1 s"; Ms = $null; Bar = $null; Ok = $light -match '^y'; Extra = "you said $light" })
    $cycles = Gaze-Cycles 5
    $results.Add([pscustomobject]@{
            What = "$label, the gaze thread's cycles over 5 s"; Ms = $null; Bar = $null
            Ok = if ($null -eq $cycles) { $null } else { $cycles -eq 0 }
            Extra = if ($null -eq $cycles) { "the gaze thread couldn't be read" } else { "$cycles cycles" }
        })
    Write-Host ('  the gaze thread over 5 s: {0}' -f $results[-1].Extra)
}

Write-Host "With the camera off, a probe opens $Camera and reads a frame..."
$p = Start-Probe
try { $ran = Run-Probe $p } finally { if (-not $p.HasExited) { try { $p.Kill() } catch { } } }
$results.Add([pscustomobject]@{
        What = 'Camera off: another app reads a frame while Hootkey runs'; Ms = $null; Bar = $null
        Ok = [bool]($ran.Result -and $ran.Result.ok)
        Extra = if ($ran.Result) { 'tries {0}' -f $ran.Result.attempts } else { 'no result' }
    })
Write-Host ('  {0}: {1}' -f $results[-1].What, $(if ($results[-1].Ok) { 'yes' } else { 'NO' }))

for ($round = 1; $round -le $Rounds; $round++) {
    Write-Host "`nRound $round of $Rounds" -ForegroundColor Yellow
    On "Round $round, on"
    Release "Round $round, off" "Wait a few seconds, then click ""Camera"" again to switch it off, and watch the camera's light." 'gaze: switched from the tray.*\bon=false'
    On "Round $round, on again"
    Release "Round $round, pause" "Wait a few seconds, then click ""Pause hints"" in the tray menu, and watch the camera's light." '^paused$'
    $click = Expect-Click 'Click "Pause hints" again to resume, and look at your monitors.' '^hints are ready$'
    $estimate = Wait-Line 'gaze has its first estimate since opening the camera' 20000
    Note "Round $round, resumed, hints ready to the first estimate" (Ms $click $estimate) $null
    $null = Expect-Click 'Click "Camera" to switch it off.' 'gaze: switched from the tray.*\bon=false'
}

$summary = @(
    'Gaze toggle check, {0:yyyy-MM-dd HH:mm}: Hootkey pid {1}, camera "{2}", calibration of {3:yyyy-MM-dd HH:mm}' -f
        (Get-Date), $hootkey.Id, $Camera, (Get-Item $calibration).LastWriteTime
    ''
    ($results | Format-Table What, Ms, Bar, Ok, Extra -AutoSize -Wrap | Out-String -Width 200).Trim()
    ''
    'Missed: {0} of {1} with a bar or a yes/no' -f @($results | Where-Object { $_.Ok -eq $false }).Count,
        @($results | Where-Object { $null -ne $_.Ok }).Count
)
$summary | Set-Content $Out
''
$summary
"Saved to $Out"
