# SPDX-License-Identifier: GPL-3.0-or-later
# M4's gaze check (docs/plans/M4.md, the done table and step 8): with you at
# the desk, does the monitor you look at get the shortest labels? Run it from
# PowerShell 7 on the Windows host, with Hootkey running, the camera switched
# on from the tray ("Camera"), a calibration that fits, and every monitor on:
#
#   .\scripts\gaze-check.ps1 [-Trials 100] [-Monitors 1,5,6] [-Seed <n>]
#       [-Rows 4] [-Columns 6] [-SkipAfter 20] [-Out <file.jsonl>] [-DryRun]
#       [-Practice]
#
# Each monitor gets a window of its own over its working area, with a grid
# of buttons. One button at a time is lit, on a monitor picked at random,
# and the cursor is parked on a monitor picked at random on its own. You
# look at the lit button as you would to work there, press the hotkey and
# type its label: don't wait or hold still for anything. When Hootkey clicks
# it, the next one is lit after 0.4 to 1 s. One that isn't clicked within
# -SkipAfter seconds is skipped. Esc, while one of its windows is in front,
# stops early.
#
# The bar (M4's done table): in at least 95% of the trials, the first invoke
# after the button lit gave the shortest labels to the button's monitor,
# `monitor` in its line of invokes.jsonl. It also says what chose each
# monitor (gaze, the cursor or the primary), how often the cursor alone
# would have been right, and the share by the button's monitor, by where on
# its monitor the button was (an edge column beside a neighbour, the outer
# edge, or the middle columns), and by whether you had to turn.
#
# It records numbers only: times, display numbers, the buttons' rows and
# columns, and what invokes.jsonl says of each invoke. No titles, text or
# pixels. Its windows are its own and close at the end, and the cursor is
# put back. The windows never cover a monitor exactly, so Hootkey doesn't
# take one for a full-screen app.
#
# -DryRun prints the monitors, the calibration's age and what it would do,
# and opens no window. -Practice runs it with one monitor or more, the
# camera off and no calibration, to try the flow; its results say so, and
# aren't the check.
#
# About 5 minutes for 100 trials. Run it twice (M4's open question 3): right
# after calibrating, and on another day without calibrating again.

#Requires -Version 7.0

param(
    [int]$Trials = 100,
    [int[]]$Monitors,
    [int]$Seed = (Get-Random -Maximum 1000000),
    [int]$Rows = 4,
    [int]$Columns = 6,
    [int]$SkipAfter = 20,
    [string]$Out,
    [switch]$DryRun,
    [switch]$Practice
)
$ErrorActionPreference = 'Stop'

$config = Join-Path $env:APPDATA 'Hootkey\config.toml'
$calibration = Join-Path $env:APPDATA 'Hootkey\gaze.json'
$invokes = Join-Path $env:LOCALAPPDATA 'Hootkey\logs\invokes.jsonl'
if (-not $Out) { $Out = Join-Path $env:TEMP ('hootkey-gaze-check-{0:yyyyMMdd-HHmmss}.jsonl' -f (Get-Date)) }
if ($Columns -lt 3) { throw '-Columns must be 3 or more: an edge column on each side, and the middle.' }

Add-Type -Namespace HootkeyGaze -Name Win -MemberDefinition @'
[DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int cx, int cy, uint flags);
[DllImport("user32.dll")] static extern IntPtr MonitorFromPoint(POINT p, uint flags);
[DllImport("shcore.dll")] static extern int GetDpiForMonitor(IntPtr m, int type, out uint x, out uint y);
[StructLayout(LayoutKind.Sequential)] public struct POINT { public int X; public int Y; }

// The effective DPI of the monitor at a point.
public static uint Dpi(int x, int y) {
    var p = new POINT { X = x, Y = y };
    uint dx, dy;
    GetDpiForMonitor(MonitorFromPoint(p, 2), 0, out dx, out dy);
    return dx;
}
'@
Add-Type -AssemblyName System.Windows.Forms, System.Drawing

# Physical pixels on every monitor, whatever its scale, for the screens'
# rectangles and for the windows this thread makes.
[void][HootkeyGaze.Win]::SetThreadDpiAwarenessContext([IntPtr](-4))
$screens = @([System.Windows.Forms.Screen]::AllScreens | Where-Object {
        -not $Monitors -or $Monitors -contains [int]($_.DeviceName -replace '\D', '') } |
    Sort-Object { $_.Bounds.X }, { $_.Bounds.Y })
if (-not $screens) { throw 'No monitor matches -Monitors.' }
function Display($s) { [int]($s.DeviceName -replace '\D', '') }
function Scale($s) { [HootkeyGaze.Win]::Dpi($s.Bounds.X + 10, $s.Bounds.Y + 10) / 96 }
# Whether another monitor touches this one's left or right side.
function Neighbour($s, [string]$side) {
    $b = $s.Bounds
    [bool](@([System.Windows.Forms.Screen]::AllScreens | Where-Object {
                $o = $_.Bounds
                $o -ne $b -and $o.Top -lt $b.Bottom -and $o.Bottom -gt $b.Top -and $(
                    if ($side -eq 'left') { [math]::Abs($o.Right - $b.Left) -le 1 } else { [math]::Abs($o.Left - $b.Right) -le 1 })
            }).Count)
}
function Now-Ms { [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() }

# invokes.jsonl is kept open by Hootkey, so it's read through a handle.
function Log-Length {
    try {
        $fs = [IO.File]::Open($invokes, 'Open', 'Read', 'ReadWrite')
        try { $fs.Length } finally { $fs.Dispose() }
    } catch { [long]0 }
}
function Read-From([string]$path, [long]$offset) {
    $fs = [IO.File]::Open($path, 'Open', 'Read', 'ReadWrite')
    try {
        [void]$fs.Seek($offset, 'Begin')
        ([IO.StreamReader]::new($fs)).ReadToEnd()
    } finally { $fs.Dispose() }
}
# The lines since the log was $offset long. A full one is renamed to
# invokes.1.jsonl, and the next line starts a new, shorter one.
function Log-Since([long]$offset) {
    if ((Log-Length) -ge $offset) { return Read-From $invokes $offset }
    (Read-From ([IO.Path]::ChangeExtension($invokes, '1.jsonl')) $offset) + (Read-From $invokes 0)
}

# The calibration and the switch, as far as files say.
$calibrated = if (Test-Path $calibration) { (Get-Item $calibration).LastWriteTime } else { $null }
$gazeLine = if (Test-Path $config) {
    Get-Content $config | Where-Object { $_ -match '^\s*"?gaze"?\s*=' } | Select-Object -First 1
} else { $null }
$gazeOn = [bool]($gazeLine -match '=\s*["'']on["'']')
$hootkey = @(Get-Process hootkey -ErrorAction SilentlyContinue)

if ($DryRun) {
    foreach ($s in $screens) {
        '{0}: {1}, working area {2}, scale {3}, neighbour on the left {4}, on the right {5}' -f (Display $s),
            $s.Bounds, $s.WorkingArea, (Scale $s), (Neighbour $s 'left'), (Neighbour $s 'right')
    }
    'Hootkey: {0}' -f $(if ($hootkey.Count -eq 1) { "running, pid $($hootkey[0].Id)" } else { "$($hootkey.Count) running" })
    'Camera in config.toml: {0}' -f $(if ($gazeLine) { $gazeLine.Trim() } else { 'no gaze line, so off' })
    'Calibration: {0}' -f $(if ($calibrated) { '{0:yyyy-MM-dd HH:mm}, {1:N1} h ago' -f $calibrated, ((Get-Date) - $calibrated).TotalHours } else { 'none' })
    'invokes.jsonl: {0}' -f $(if (Test-Path $invokes) { "$(Log-Length) bytes" } else { 'NOT FOUND' })
    'Would light {0} buttons, of a {1} x {2} grid on each of {3} monitors, seed {4}; results to {5}' -f
        $Trials, $Rows, $Columns, $screens.Count, $Seed, $Out
    return
}

if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The machine is locked.' }
if ($hootkey.Count -ne 1) { throw "$($hootkey.Count) Hootkeys are running; the check needs one." }
if (-not (Test-Path $invokes)) { throw "No $invokes." }
if (-not $Practice) {
    if ($screens.Count -lt 2) { throw 'The check needs two monitors or more.' }
    if (-not $calibrated) { throw "No calibration ($calibration): calibrate from the tray first." }
    if (-not $gazeOn) { throw 'The camera is off in config.toml: switch it on from the tray ("Camera") first.' }
}

# --- The windows -----------------------------------------------------------

# Not $LIT: PowerShell ignores case, and $lit is the lit button.
$DIM_BACK = [System.Drawing.Color]::FromArgb(58, 58, 58)
$DIM_TEXT = [System.Drawing.Color]::FromArgb(130, 130, 130)
$LIT_BACK = [System.Drawing.Color]::FromArgb(255, 196, 0)
$script:caption = ''
$script:stop = $false
$clicks = [System.Collections.Generic.Queue[object]]::new()
$forms = [System.Collections.Generic.List[object]]::new()
$buttons = [System.Collections.Generic.List[object]]::new()
$fonts = @{}
# Lit or dim, with the cursor over it or not: the parked cursor mustn't
# make a dim button look lit.
function Paint-Button($b, [bool]$lit) {
    $back = if ($lit) { $LIT_BACK } else { $DIM_BACK }
    $b.BackColor = $back
    $b.FlatAppearance.MouseOverBackColor = $back
    $b.FlatAppearance.MouseDownBackColor = $back
    $b.ForeColor = if ($lit) { [System.Drawing.Color]::Black } else { $DIM_TEXT }
}

foreach ($s in $screens) {
    $area = $s.WorkingArea
    $height = $area.Height
    # Never exactly the monitor: Hootkey would take it for a full-screen app.
    if ($area -eq $s.Bounds) { $height-- }
    $scale = Scale $s
    $f = [System.Windows.Forms.Form]::new()
    $f.Text = 'Hootkey gaze check'
    $f.FormBorderStyle = 'None'
    $f.AutoScaleMode = 'None'
    $f.StartPosition = 'Manual'
    $f.Location = $area.Location
    $f.Size = [System.Drawing.Size]::new($area.Width, $height)
    $f.BackColor = [System.Drawing.Color]::FromArgb(24, 24, 24)
    $f.ShowInTaskbar = $false
    $f.TopMost = $true
    $f.KeyPreview = $true
    $f.Tag = $forms.Count
    $fonts[$forms.Count] = [System.Drawing.Font]::new('Segoe UI', [float](16 * $scale), [System.Drawing.GraphicsUnit]::Pixel)
    $f.Add_KeyDown({ param($sender, $e) if ($e.KeyCode -eq 'Escape') { $script:stop = $true } })
    # Drawn, not a control, so accessibility sees no element and no hint.
    $f.Add_Paint({
            param($sender, $e)
            $font = $fonts[$sender.Tag]
            $size = $e.Graphics.MeasureString($script:caption, $font)
            $e.Graphics.DrawString($script:caption, $font, [System.Drawing.Brushes]::Gray,
                ($sender.ClientSize.Width - $size.Width) / 2, $font.Height * 0.6)
        })
    $w = [int](120 * $scale); $h = [int](44 * $scale)
    $top = [int](3 * $fonts[$forms.Count].Height)
    $cellW = $area.Width / $Columns
    $cellH = ($height - $top) / $Rows
    for ($r = 0; $r -lt $Rows; $r++) {
        for ($c = 0; $c -lt $Columns; $c++) {
            $b = [System.Windows.Forms.Button]::new()
            $b.FlatStyle = 'Flat'
            $b.FlatAppearance.BorderSize = 0
            Paint-Button $b $false
            $b.TabStop = $false
            $b.Font = $fonts[$forms.Count]
            # A name of its own, as an accessible button has; never logged.
            $b.Text = '{0}{1}' -f [char](65 + $r), ($c + 1)
            $b.Size = [System.Drawing.Size]::new($w, $h)
            $cx = ($c + 0.5) * $cellW
            $cy = $top + ($r + 0.5) * $cellH
            $b.Location = [System.Drawing.Point]::new([int]($cx - $w / 2), [int]($cy - $h / 2))
            $b.Tag = $buttons.Count
            $b.Add_Click({ param($sender, $e) $clicks.Enqueue([pscustomobject]@{ Index = [int]$sender.Tag; At = (Now-Ms) }) })
            $f.Controls.Add($b)
            $place = if ($c -eq 0) { if (Neighbour $s 'left') { 'beside' } else { 'outer' } }
            elseif ($c -eq $Columns - 1) { if (Neighbour $s 'right') { 'beside' } else { 'outer' } }
            else { 'middle' }
            $buttons.Add([pscustomobject]@{
                    Index = $buttons.Count; Button = $b; Screen = $s; Display = (Display $s); Row = $r; Column = $c
                    XFraction = [math]::Round(($c + 0.5) / $Columns, 3); Place = $place
                })
        }
    }
    $forms.Add([pscustomobject]@{ Form = $f; Screen = $s; Area = $area; Height = $height })
}

function Pump([int]$ms) {
    $until = (Now-Ms) + $ms
    do {
        [System.Windows.Forms.Application]::DoEvents()
        Start-Sleep -Milliseconds 10
    } while ((Now-Ms) -lt $until -and -not $script:stop)
}
function Say([string]$text) {
    $script:caption = $text
    foreach ($f in $forms) { $f.Form.Invalidate() }
}
function Cursor {
    $p = New-Object HootkeyGaze.Win+POINT
    [void][HootkeyGaze.Win]::GetCursorPos([ref]$p)
    $p
}

$cursorBefore = Cursor
$rng = [Random]::new($Seed)
$results = [System.Collections.Generic.List[object]]::new()
$logFrom = Log-Length
$startedMs = Now-Ms
try {
    foreach ($f in $forms) {
        $f.Form.Show()
        # Where asked, in physical pixels, whatever the scale it was made at.
        [void][HootkeyGaze.Win]::SetWindowPos($f.Form.Handle, [IntPtr]::Zero, $f.Area.X, $f.Area.Y, $f.Area.Width,
            $f.Height, 0x0014) # no z-order, no activate
    }
    # Time for Hootkey to walk the new windows.
    for ($n = 5; $n -gt 0 -and -not $script:stop; $n--) {
        Say "Gaze check: look at the lit button, press the hotkey, type its label. Esc stops. Starting in $n s."
        Pump 1000
    }
    $previous = $null
    for ($i = 1; $i -le $Trials -and -not $script:stop; $i++) {
        $s = $screens[$rng.Next($screens.Count)]
        $choices = @($buttons | Where-Object { $_.Display -eq (Display $s) -and $_ -ne $previous })
        $lit = $choices[$rng.Next($choices.Count)]
        $cs = $screens[$rng.Next($screens.Count)]
        $cx = $cs.Bounds.X + $rng.Next(20, $cs.Bounds.Width - 20)
        $cy = $cs.Bounds.Y + $rng.Next(20, $cs.Bounds.Height - 20)
        [void][HootkeyGaze.Win]::SetCursorPos($cx, $cy)
        $parked = Cursor
        $clicks.Clear()
        Say "Trial $i of $Trials. Esc stops."
        Paint-Button $lit.Button $true
        $litMs = Now-Ms
        $clickedMs = $null
        $wrong = 0
        while (-not $script:stop -and -not $clickedMs -and (Now-Ms) - $litMs -lt $SkipAfter * 1000) {
            [System.Windows.Forms.Application]::DoEvents()
            Start-Sleep -Milliseconds 5
            while ($clicks.Count) {
                $c = $clicks.Dequeue()
                if ($c.Index -eq $lit.Index) { $clickedMs = $c.At } else { $wrong++ }
            }
        }
        $endMs = Now-Ms
        Paint-Button $lit.Button $false
        $results.Add([pscustomobject]@{
                trial = $i; display = $lit.Display; row = $lit.Row; column = $lit.Column; x_fraction = $lit.XFraction
                place = $lit.Place; previous_display = if ($previous) { $previous.Display } else { $null }
                cursor_display = [int]([System.Windows.Forms.Screen]::FromPoint([System.Drawing.Point]::new($parked.X, $parked.Y)).DeviceName -replace '\D', '')
                lit_ms = $litMs; clicked_ms = $clickedMs; end_ms = $endMs; wrong_clicks = $wrong
                stopped = [bool]($script:stop -and -not $clickedMs)
            })
        $previous = $lit
        if ($clickedMs) { Pump (400 + $rng.Next(600)) }
    }
} finally {
    foreach ($f in $forms) { $f.Form.Close(); $f.Form.Dispose() }
    foreach ($font in $fonts.Values) { $font.Dispose() }
    [void][HootkeyGaze.Win]::SetCursorPos($cursorBefore.X, $cursorBefore.Y)
}

# --- What it found ---------------------------------------------------------

# Hootkey writes an invoke's line when it ends, after its click.
Start-Sleep -Milliseconds 1500
$lines = @((Log-Since $logFrom) -split "`n" | Where-Object { $_.Trim() } | ForEach-Object {
        try { $_ | ConvertFrom-Json } catch { $null }
    } | Where-Object { $_ -and $_.unix_ms -ge $startedMs } | Sort-Object unix_ms)

$used = 0
foreach ($t in $results) {
    $mine = @($lines | Where-Object { $_.unix_ms -ge $t.lit_ms -and $_.unix_ms -le $t.end_ms })
    $used += $mine.Count
    $first = $mine | Select-Object -First 1
    $t | Add-Member invokes $mine.Count
    foreach ($k in 'monitor', 'chosen_by', 'cursor_monitor', 'gaze_monitor', 'gaze_order', 'gaze_confidence',
        'gaze_age_ms', 'gaze_yaw', 'gaze_pitch', 'gaze_unused', 'outcome', 'keys', 'target_monitor') {
        $t | Add-Member $k $(if ($first) { $first.$k } else { $null })
    }
    $t | Add-Member hotkey_after_ms $(if ($first) { $first.unix_ms - $t.lit_ms } else { $null })
    $t | Add-Member right $(if ($first) { $first.monitor -eq $t.display } else { $null })
}
$results | ForEach-Object { $_ | ConvertTo-Json -Compress } | Set-Content $Out

function Share($of, $all) { if ($all) { '{0} of {1} ({2:N1}%)' -f $of, $all, (100 * $of / $all) } else { 'none' } }
function At([double[]]$v, [double]$p) {
    if (-not $v.Count) { return $null }
    $sorted = $v | Sort-Object
    $sorted[[math]::Max(0, [math]::Ceiling($p / 100 * $sorted.Count) - 1)]
}
function Right($rows) { @($rows | Where-Object right).Count }

$done = @($results | Where-Object { $_.invokes -gt 0 })
$right = Right $done
$summary = @(
    'Gaze check{0}, {1:yyyy-MM-dd HH:mm}, seed {2}: {3}' -f $(if ($Practice) { ' (PRACTICE: not the check)' }), (Get-Date), $Seed, $Out
    '{0}; the camera {1} in config.toml; monitors left to right: {2}' -f $(if ($calibrated) {
            'Calibrated {0:yyyy-MM-dd HH:mm}, {1:N1} h before' -f $calibrated, ((Get-Date) - $calibrated).TotalHours
        } else { 'No calibration' }), $(if ($gazeOn) { 'on' } else { 'off' }),
        (($screens | ForEach-Object { Display $_ }) -join ', ')
    'Trials: {0}, {1} with an invoke; {2} skipped after {3} s; {4} stopped; {5} invokes outside a trial' -f
        $results.Count, $done.Count, @($results | Where-Object { -not $_.clicked_ms -and -not $_.stopped }).Count,
        $SkipAfter, @($results | Where-Object stopped).Count, ($lines.Count - $used)
    ''
    'The bar: the shortest labels went to the button''s monitor in {0}; bar 95%: {1}' -f (Share $right $done.Count),
        $(if ($Practice) { 'not judged in practice' } elseif ($done.Count -and $right / $done.Count -ge 0.95) { 'PASS' } else { 'FAIL' })
)
foreach ($by in 'gaze', 'cursor', 'primary') {
    $g = @($done | Where-Object chosen_by -eq $by)
    if ($g) { $summary += '  chosen by {0}: {1}, right {2}' -f $by, $g.Count, (Right $g) }
}
$unused = @($done | Where-Object { $_.chosen_by -ne 'gaze' -and $_.gaze_unused } | Group-Object gaze_unused |
        Sort-Object Count -Descending | ForEach-Object { '{0} {1}' -f $_.Count, $_.Name }) -join ', '
if ($unused) { $summary += "  why gaze didn't choose: $unused" }
$summary += "  gaze's newest estimate was the button's monitor, used or not: {0}" -f
    (Share @($done | Where-Object { $_.gaze_monitor -eq $_.display }).Count $done.Count)
$summary += '  the cursor''s monitor alone would have been: {0}' -f
    (Share @($done | Where-Object { $_.cursor_monitor -eq $_.display }).Count $done.Count)
$summary += ''
$summary += 'By the button''s monitor:'
foreach ($s in $screens) {
    $g = @($done | Where-Object display -eq (Display $s))
    $summary += '  display {0}: {1}' -f (Display $s), (Share (Right $g) $g.Count)
}
$summary += 'By the button''s place on its monitor:'
foreach ($p in @(@('middle', 'middle columns'), @('beside', 'edge column beside a neighbour'), @('outer', 'outer edge column'))) {
    $g = @($done | Where-Object place -eq $p[0])
    if ($g) { $summary += '  {0}: {1}' -f $p[1], (Share (Right $g) $g.Count) }
}
$summary += 'By turning:'
$turned = @($done | Where-Object { $null -ne $_.previous_display -and $_.previous_display -ne $_.display })
$stayed = @($done | Where-Object { $null -ne $_.previous_display -and $_.previous_display -eq $_.display })
$summary += '  to another monitor: {0}' -f (Share (Right $turned) $turned.Count)
$summary += '  on the same monitor: {0}' -f (Share (Right $stayed) $stayed.Count)
$summary += ''
$after = [double[]]@($done | ForEach-Object { $_.hotkey_after_ms })
$summary += 'Lit to hotkey: p50 {0} ms, p95 {1} ms' -f (At $after 50), (At $after 95)
$age = [double[]]@($done | Where-Object { $null -ne $_.gaze_age_ms } | ForEach-Object { $_.gaze_age_ms })
$conf = [double[]]@($done | Where-Object { $null -ne $_.gaze_confidence } | ForEach-Object { $_.gaze_confidence })
if ($age.Count) {
    $summary += "Gaze's estimate at the hotkey: age p50 {0} ms, p95 {1} ms; confidence p50 {2}, p5 {3}" -f
        (At $age 50), (At $age 95), (At $conf 50), (At $conf 5)
}
$keysRight = @($done | Where-Object { $_.right -and $null -ne $_.keys } | ForEach-Object { $_.keys })
$keysWrong = @($done | Where-Object { -not $_.right -and $null -ne $_.keys } | ForEach-Object { $_.keys })
$summary += 'Keys typed at the first invoke: {0} at the mean when right (n = {1}), {2} when wrong (n = {3})' -f
    $(if ($keysRight) { '{0:N2}' -f ($keysRight | Measure-Object -Average).Average } else { '-' }), $keysRight.Count,
    $(if ($keysWrong) { '{0:N2}' -f ($keysWrong | Measure-Object -Average).Average } else { '-' }), $keysWrong.Count
$summary += 'Other buttons clicked: {0}; trials with more than one invoke: {1}' -f
    ($results | Measure-Object wrong_clicks -Sum).Sum, @($done | Where-Object { $_.invokes -gt 1 }).Count

$summary | Set-Content ([IO.Path]::ChangeExtension($Out, '.txt'))
''
$summary
