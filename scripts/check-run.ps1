# SPDX-License-Identifier: GPL-3.0-or-later
# Hootkey's checks with real actions, for M2's done table (docs/PLAN.md,
# step 9). Run it from PowerShell 7 on the Windows host, with the machine
# unlocked and Hootkey not running, after `scripts/win-build.sh --release`:
#
#   .\scripts\check-run.ps1 [-Check canvas|actions|both] [-Buttons 100]
#       [-Monitors 1,5,6] [-Exe <path>] [-Out <file.jsonl>] [-DryRun]
#
# canvas: the canvas page (crates/hootkey-bench/fixtures/pages/canvas.html),
#   of which accessibility sees nothing, in a Chrome window of its own on
#   each monitor. Each of its 100 buttons gets one invoke and one click. A
#   button counts if the page saw the click land on it. The bar: at least 95
#   of 100 on every monitor.
# actions: M1's 39-action check (docs/plans/M1.md, step 8), with vision on.
#   On each monitor, a click, a right click, a double click and a move in
#   Chrome (the elements page), File Explorer and VS Code, each in a window
#   of its own on throwaway files, and a click on the canvas page: 12 clicks,
#   9 right clicks, 9 double clicks and 9 moves. Each must land within 1 px
#   of its target's centre (the canvas click: on its button) and do what it
#   should, read back from the page, from File Explorer and from VS Code.
#   A centre is the one the app's accessibility reports, which Hootkey
#   clicks: Chrome's box for a page element can be 1-2 px off where the page
#   drew it, so that offset is logged apart. A VS Code file row holds a group
#   with an action of its own, which keeps a hint of its own (D-040); a
#   landing on that group's centre counts, and is marked as inner.
#
# How it knows the label: hints are ranked by their distance from the
# cursor, so with the cursor a few pixels from the target's centre, the
# target's hint gets the first label: A, AA or AAA, by how many hints there
# are. It types A, holding the action's modifier on each key, since only the
# last key's counts, until the cursor moves or the invoke is logged.
#
# It records only counts, sizes, times and the kinds of targets: never
# titles, names or text. The names it looks for are those of its own files.
# It saves no pixels. It moves and closes only windows it opened; its files,
# and the throwaway Chrome and VS Code profiles, are in a folder of its own
# under %TEMP%, removed at the end. The pages are served on 127.0.0.1 only.
#
# -DryRun prints the monitors and what it would do, checks that the pages
# are served with the reporter added, and opens no window.
#
# Keep off the keyboard and mouse while it runs: about 6 minutes for canvas
# on three monitors, and 4 for actions.
param(
    [ValidateSet('canvas', 'actions', 'both')][string]$Check = 'both',
    [int]$Buttons = 100,
    [int[]]$Monitors,
    [string]$Exe,
    [string]$Out,
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'

$repo = Split-Path $PSScriptRoot -Parent
if (-not $Exe) { $Exe = Join-Path $repo 'out\windows\hootkey.exe' }
if (-not $Out) { $Out = Join-Path $env:TEMP ('hootkey-check-{0:yyyyMMdd-HHmmss}.jsonl' -f (Get-Date)) }
$invokes = Join-Path $env:LOCALAPPDATA 'Hootkey\logs\invokes.jsonl'
$pages = Join-Path $repo 'crates\hootkey-bench\fixtures\pages'
$reporter = Join-Path $PSScriptRoot 'check-page.js'
$chromeExe = @(
    "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
    "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
    "$env:LOCALAPPDATA\Google\Chrome\Application\chrome.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
$codeExe = (Get-Command code.cmd -ErrorAction SilentlyContinue).Source
if ($codeExe) { $codeExe = Join-Path (Split-Path (Split-Path $codeExe)) 'Code.exe' }
if ($codeExe -and -not (Test-Path $codeExe)) { $codeExe = $null }

Add-Type -TypeDefinition @'
using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.IO;
using System.Net;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace HootkeyCheck {
public static class Win {
    [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr w, uint msg, IntPtr wp, IntPtr lp);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w, out RECT r);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr w);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w, out uint pid);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromPoint(POINT p, uint flags);
    [DllImport("shcore.dll")] static extern int GetDpiForMonitor(IntPtr m, int type, out uint x, out uint y);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc, IntPtr lp);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc proc, IntPtr lp);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr w, StringBuilder s, int n);
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X; public int Y; }
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    delegate bool EnumProc(IntPtr w, IntPtr lp);

    public static string Class(IntPtr w) {
        var s = new StringBuilder(256);
        GetClassNameW(w, s, s.Capacity);
        return s.ToString();
    }

    public static uint Pid(IntPtr w) {
        uint pid;
        GetWindowThreadProcessId(w, out pid);
        return pid;
    }

    // The visible top-level windows of a class (null: any) and a process
    // (0: any).
    public static List<IntPtr> Visible(string cls, uint pid) {
        var found = new List<IntPtr>();
        EnumWindows((w, lp) => {
            if (IsWindowVisible(w) && (cls == null || Class(w) == cls) && (pid == 0 || Pid(w) == pid)) found.Add(w);
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static IntPtr Child(IntPtr parent, string cls) {
        IntPtr hit = IntPtr.Zero;
        EnumChildWindows(parent, (w, lp) => {
            if (Class(w) == cls) { hit = w; return false; }
            return true;
        }, IntPtr.Zero);
        return hit;
    }

    // The effective DPI of the monitor at a point.
    public static uint Dpi(int x, int y) {
        var p = new POINT { X = x, Y = y };
        uint dx, dy;
        GetDpiForMonitor(MonitorFromPoint(p, 2), 0, out dx, out dy);
        return dx;
    }
}

// Serves the fixture pages with the reporter added, and keeps what they post.
public class Server {
    readonly HttpListener listener = new HttpListener();
    readonly string pages, reporter;
    public readonly ConcurrentQueue<string> Posts = new ConcurrentQueue<string>();

    public Server(string prefix, string pages, string reporter) {
        listener.Prefixes.Add(prefix);
        this.pages = pages;
        this.reporter = reporter;
    }

    public void Start() {
        listener.Start();
        var t = new Thread(Loop);
        t.IsBackground = true;
        t.Start();
    }

    public void Stop() {
        try { listener.Close(); } catch { }
    }

    void Loop() {
        while (true) {
            HttpListenerContext c;
            try { c = listener.GetContext(); } catch { return; }
            try { Handle(c); } catch { try { c.Response.Abort(); } catch { } }
        }
    }

    void Handle(HttpListenerContext c) {
        var name = c.Request.Url.AbsolutePath.TrimStart('/');
        if (c.Request.HttpMethod == "POST") {
            using (var r = new StreamReader(c.Request.InputStream, Encoding.UTF8)) {
                Posts.Enqueue("/" + name + " " + r.ReadToEnd());
            }
            c.Response.StatusCode = 204;
            c.Response.Close();
            return;
        }
        string file = null;
        if (name == "check-page.js") file = reporter;
        else if (name.Length > 0 && name.IndexOfAny(new[] { '/', '\\', ':' }) < 0) file = Path.Combine(pages, name);
        if (file == null || !File.Exists(file)) {
            c.Response.StatusCode = 404;
            c.Response.Close();
            return;
        }
        var html = file.EndsWith(".html");
        var text = File.ReadAllText(file);
        // The reporter, and no offer to translate: its bubble would cover
        // part of the screen.
        if (html) text = text.Replace("<head>", "<head>\n<meta name=\"google\" content=\"notranslate\">")
            .Replace("</body>", "<script src=\"check-page.js\"></script>\n</body>");
        var bytes = Encoding.UTF8.GetBytes(text);
        c.Response.ContentType = (html ? "text/html" : "text/javascript") + "; charset=utf-8";
        c.Response.Headers.Add("Cache-Control", "no-store");
        c.Response.ContentLength64 = bytes.Length;
        c.Response.OutputStream.Write(bytes, 0, bytes.Length);
        c.Response.Close();
    }
}
}
'@
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase, System.Windows.Forms
$UIA = [System.Windows.Automation.AutomationElement]
$CT = [System.Windows.Automation.ControlType]

# Physical pixels on every monitor, whatever its scale; UI Automation's
# rectangles too.
[void][HootkeyCheck.Win]::SetThreadDpiAwarenessContext([IntPtr](-4))
$screens = @([System.Windows.Forms.Screen]::AllScreens | Where-Object {
        -not $Monitors -or $Monitors -contains [int]($_.DeviceName -replace '\D', '') })
if (-not $screens) { throw 'No monitor matches -Monitors.' }
function Scale($s) { [HootkeyCheck.Win]::Dpi($s.Bounds.X + 10, $s.Bounds.Y + 10) / 96 }
function Display($s) { $s.DeviceName -replace '^\\\\\.\\', '' }

# --- The server ------------------------------------------------------------

$server = $null
$base = $null
foreach ($port in (Get-Random -Minimum 47100 -Maximum 47900) | ForEach-Object { $_, ($_ + 1), ($_ + 2) }) {
    $try = [HootkeyCheck.Server]::new("http://127.0.0.1:$port/", $pages, $reporter)
    try { $try.Start(); $server = $try; $base = "http://127.0.0.1:$port"; break } catch { $try.Stop() }
}
if (-not $server) { throw 'No free port for the pages.' }

# Pages' posts: /targets updates what a page says of itself, /event is kept.
$pageState = @{}
$events = [System.Collections.Generic.List[object]]::new()
function Pump {
    $s = $null
    while ($server.Posts.TryDequeue([ref]$s)) {
        $path, $json = $s -split ' ', 2
        $o = $json | ConvertFrom-Json
        if ($path -eq '/targets') { $pageState[$o.page] = $o } else { $events.Add($o) }
    }
}
function Clear-Events { Pump; $events.Clear() }

# The first value the block gives that isn't empty or false, within ms.
function Wait-Until([int]$ms, [scriptblock]$block) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        $v = & $block
        if ($v) { return $v }
        Start-Sleep -Milliseconds 10
    } while ($clock.ElapsedMilliseconds -lt $ms)
    $null
}

if ($DryRun) {
    try {
        $screens | ForEach-Object { '{0}: {1}, scale {2}' -f (Display $_), $_.Bounds, (Scale $_) }
        foreach ($p in 'canvas.html', 'elements.html') {
            $html = (Invoke-WebRequest "$base/$p" -UseBasicParsing).Content
            '{0}: served, {1} bytes, reporter {2}' -f $p, $html.Length,
                $(if ($html -match 'check-page\.js') { 'added' } else { 'MISSING' })
        }
        $js = (Invoke-WebRequest "$base/check-page.js" -UseBasicParsing).Content
        'check-page.js: {0} bytes' -f $js.Length
        'Chrome: {0}' -f $(if ($chromeExe) { $chromeExe } else { 'NOT FOUND' })
        'VS Code: {0}' -f $(if ($codeExe) { $codeExe } else { 'NOT FOUND' })
        if ($Check -ne 'actions') { 'Would click {0} canvas buttons on each of {1} monitors' -f $Buttons, $screens.Count }
        if ($Check -ne 'canvas') { 'Would do {0} actions: 4 in each of 3 apps, and a canvas click, per monitor' -f (13 * $screens.Count) }
        "With $Exe; results to $Out"
    } finally { $server.Stop() }
    return
}

if (Get-Process LogonUI -ErrorAction SilentlyContinue) { $server.Stop(); throw 'The machine is locked.' }
if (Get-Process hootkey -ErrorAction SilentlyContinue) { $server.Stop(); throw 'Hootkey is running; quit it first (hootkey quit).' }
if (-not (Test-Path $Exe)) { $server.Stop(); throw "No $Exe; build it first." }
if (-not $chromeExe) { $server.Stop(); throw 'Chrome not found.' }
if ($Check -ne 'canvas' -and -not $codeExe) { $server.Stop(); throw 'VS Code (code.cmd) not found.' }

# --- Input -----------------------------------------------------------------

function Key([int[]]$k, [bool]$up) {
    [HootkeyCheck.Win]::keybd_event([byte]$k[0], [byte]$k[1], $(if ($up) { 2 } else { 0 }), [UIntPtr]::Zero)
}
function Press([int[]]$k) { Key $k $false; Start-Sleep -Milliseconds 30; Key $k $true }
$CAPS = 0x14, 0x3A
$KEY_A = 0x41, 0x1E
$ESC = 0x1B, 0x01
# The default action modifiers (docs/plans/M1.md): none, Shift, Ctrl, Alt.
$MODIFIER = @{ click = $null; right_click = @(0x10, 0x2A); double_click = @(0x11, 0x1D); move = @(0x12, 0x38) }

function Cursor {
    $p = New-Object HootkeyCheck.Win+POINT
    [void][HootkeyCheck.Win]::GetCursorPos([ref]$p)
    $p
}

# invokes.jsonl is kept open by Hootkey, so its length is read from a handle.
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
# Whether it has got a line since it was $from long.
function Log-Changed([long]$from) {
    $length = Log-Length
    $length -gt 0 -and $length -ne $from
}

# One invoke and its action on a target centred at (cx, cy), w × h physical
# pixels: the cursor a few pixels from the centre, the hotkey, then A until
# it acts. Returns the invoke's log record and where the cursor ended.
function Invoke-Action([double]$cx, [double]$cy, [double]$w, [double]$h, [string]$action) {
    $sx = [int][math]::Round($cx + [math]::Min(3, [math]::Floor($w / 4)))
    $sy = [int][math]::Round($cy + [math]::Min(2, [math]::Floor($h / 4)))
    if (-not (Get-Process -Id $hootkey.Id -ErrorAction SilentlyContinue)) { throw 'Hootkey is no longer running.' }
    [void][HootkeyCheck.Win]::SetCursorPos($sx, $sy)
    Start-Sleep -Milliseconds 150
    Clear-Events
    $from = Log-Length
    Press $CAPS
    Start-Sleep -Milliseconds 350
    $mod = $MODIFIER[$action]
    $keys = 0
    $acted = $false
    while (-not $acted -and $keys -lt 3) {
        if ($mod) { Key $mod $false }
        Press $KEY_A
        if ($mod) { Key $mod $true }
        $keys++
        $acted = [bool](Wait-Until 200 { $c = Cursor; $c.X -ne $sx -or $c.Y -ne $sy -or (Log-Changed $from) })
    }
    if (-not $acted) { Press $ESC }
    [void](Wait-Until 1500 { Log-Changed $from })
    $line = @((Log-Since $from) -split "`n" | Where-Object { $_.Trim() }) | Select-Object -Last 1
    $landed = Cursor
    [pscustomobject]@{
        Record = if ($line) { $line | ConvertFrom-Json } else { $null }
        Keys = $keys; Acted = $acted; W = $w; H = $h; Inner = $false
        Dx = $landed.X - $cx; Dy = $landed.Y - $cy; PageDx = $null; PageDy = $null
    }
}

$results = [System.Collections.Generic.List[object]]::new()
function Add-Result($check, $app, $s, $action, $kind, $a, [bool]$did, [string]$why) {
    $r = $a.Record
    $within = [math]::Abs($a.Dx) -le 1 -and [math]::Abs($a.Dy) -le 1
    $results.Add([pscustomobject]@{
            check = $check; app = $app; display = (Display $s); scale = (Scale $s); action = $action; kind = $kind
            ok = [bool]($did -and ($within -or $check -eq 'canvas' -or $app -eq 'canvas'))
            did = $did; why = $why; within_1px = $within
            dx = [math]::Round($a.Dx, 1); dy = [math]::Round($a.Dy, 1); keys = $a.Keys
            w = [math]::Round($a.W); h = [math]::Round($a.H); page_dx = $a.PageDx; page_dy = $a.PageDy; inner = $a.Inner
            outcome = $r.outcome; source = $r.source; hints = $r.hints; vision_hints = $r.vision_hints
            tiles_wanted = $r.tiles_wanted; tiles_late = $r.tiles_late; t1_ms = $r.t1_ms
        })
}

# --- Windows ---------------------------------------------------------------

$ours = [System.Collections.Generic.List[IntPtr]]::new()

# Starts a program and returns the window it opens: one of that class which
# wasn't there before, and if `marker` is given, of a process started with it
# (our own profile folder), since your Chrome's windows have the same class
# and executable. Never a window of yours.
function Open-Window([string]$class, [string]$marker, [string]$file, [string[]]$arguments) {
    $before = [HootkeyCheck.Win]::Visible($class, 0)
    $ofOurs = {
        param($w)
        if (-not $marker) { return $true }
        $p = Get-CimInstance Win32_Process -Filter "ProcessId=$([HootkeyCheck.Win]::Pid($w))"
        $p -and $p.CommandLine -and $p.CommandLine.Contains($marker)
    }
    Start-Process -FilePath $file -ArgumentList $arguments -WindowStyle Normal
    for ($i = 0; $i -lt 120; $i++) {
        Start-Sleep -Milliseconds 250
        $new = @([HootkeyCheck.Win]::Visible($class, 0) | Where-Object { $before -notcontains $_ -and (& $ofOurs $_) })
        if (-not $new.Count) { continue }
        # A browser can show small windows of its own (bubbles, popups):
        # ours is the one large one.
        $sizes = $new | ForEach-Object { $r = Rect $_; [pscustomobject]@{ W = $_; X = $r.Right - $r.Left; Y = $r.Bottom - $r.Top } }
        $large = @($sizes | Where-Object { $_.X -ge 400 -and $_.Y -ge 300 })
        if ($new.Count -gt 1) { '{0} new windows: {1}' -f $new.Count, (($sizes | ForEach-Object { '{0}x{1}' -f $_.X, $_.Y }) -join ', ') | Write-Host }
        if ($large.Count -eq 1) { $ours.Add($large[0].W); return $large[0].W }
        if ($large.Count -gt 1) { throw "$file opened $($large.Count) large windows; can't tell which is ours." }
    }
    throw "$file opened no window of its own. (File Explorer may open folders in a tab: turn that off.)"
}

# Puts a window on a monitor, on top, without activating it: 90% of the
# working area, so the canvas page's 1280 × 800 fits inside the viewport
# with room to spare on the 150% panel too.
function Move-ToScreen([IntPtr]$window, $s) {
    $b = $s.WorkingArea
    $x = $b.X + [int]($b.Width * 0.05); $y = $b.Y + [int]($b.Height * 0.05)
    # Twice: moving to another scale resizes the window once it is there.
    foreach ($i in 1, 2) {
        [void][HootkeyCheck.Win]::SetWindowPos($window, [IntPtr]::Zero, $x, $y,
            [int]($b.Width * 0.9), [int]($b.Height * 0.9), 0x0010) # on top, no activate
        Start-Sleep -Milliseconds 300
    }
}

function Rect([IntPtr]$w) {
    $r = New-Object HootkeyCheck.Win+RECT
    [void][HootkeyCheck.Win]::GetWindowRect($w, [ref]$r)
    $r
}

# UI Automation must be in physical pixels for the centres to be right.
function Assert-Physical([IntPtr]$w) {
    $r = Rect $w
    $u = $UIA::FromHandle($w).Current.BoundingRectangle
    # Within Windows 11's invisible borders; on the 150% panel, logical
    # pixels would be a third off.
    if ([math]::Abs($u.X - $r.Left) -gt 16 -or [math]::Abs($u.Width - ($r.Right - $r.Left)) -gt 32) {
        throw "UI Automation's rectangles aren't physical pixels here ($($u.X), $($u.Width) against $($r.Left), $($r.Right - $r.Left))."
    }
}

# A page on a monitor: where its viewport is, in physical pixels, and its
# targets, once it has drawn at that monitor's scale.
function Show-Page([IntPtr]$window, [string]$page, $s) {
    Move-ToScreen $window $s
    $scale = Scale $s
    $up = Wait-Until 15000 { Pump; $t = $pageState[$page]; $t -and [math]::Abs($t.dpr - $scale) -lt 0.01 }
    if (-not $up) { throw "The $page page didn't come up at scale $scale on $(Display $s)." }
    Start-Sleep -Milliseconds 700
    Pump
    $t = $pageState[$page]
    $content = [HootkeyCheck.Win]::Child($window, 'Chrome_RenderWidgetHostHWND')
    if ($content -eq [IntPtr]::Zero) { throw "Chrome's window has no content window." }
    $r = Rect $content
    $vw = [math]::Round($t.viewport.w * $t.dpr); $vh = [math]::Round($t.viewport.h * $t.dpr)
    if ([math]::Abs(($r.Right - $r.Left) - $vw) -gt 2 -or [math]::Abs(($r.Bottom - $r.Top) - $vh) -gt 2) {
        throw "Chrome's content window ($($r.Right - $r.Left) x $($r.Bottom - $r.Top)) isn't the page's viewport ($vw x $vh)."
    }
    if ($t.viewport.w -le 1280 -or $t.viewport.h -le 800) {
        throw "The viewport ($($t.viewport.w) x $($t.viewport.h)) must be larger than the page, or accessibility counts the page as known."
    }
    [pscustomobject]@{ X = $r.Left; Y = $r.Top; Targets = @($t.targets) }
}

# The accessibility element Chrome reports for a page target: the one at its
# centre, or the nearest ancestor of about its size.
function Box-At([double]$x, [double]$y, [double]$w, [double]$h) {
    $el = $UIA::FromPoint([System.Windows.Point]::new($x, $y))
    $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
    for ($k = 0; $el -and $k -lt 6; $k++) {
        $b = $el.Current.BoundingRectangle
        if ($b.Width -ge $w - 4 -and $b.Height -ge $h - 4) {
            if ($b.Width -le $w + 8 -and $b.Height -le $h + 8) { return $b }
            return $null
        }
        $el = $walker.GetParent($el)
    }
    $null
}

# An action on a page target. An accessibility target's centre is that of
# the box Chrome reports for it, as in File Explorer and VS Code; where it
# landed against the page's own box is kept too.
function Page-Action($check, $app, $s, $p, $t, [string]$action) {
    $px = $p.X + $t.x + $t.w / 2; $py = $p.Y + $t.y + $t.h / 2
    $cx, $cy, $w, $h = $px, $py, $t.w, $t.h
    if ($app -eq 'chrome') {
        $b = Box-At $px $py $t.w $t.h
        if (-not $b) { throw "Chrome reports no element of the target's size at its centre." }
        $cx = $b.X + $b.Width / 2; $cy = $b.Y + $b.Height / 2; $w = $b.Width; $h = $b.Height
    }
    $a = Invoke-Action $cx $cy $w $h $action
    $a.PageDx = [math]::Round($a.Dx + $cx - $px, 1); $a.PageDy = [math]::Round($a.Dy + $cy - $py, 1)
    $want = @{ click = 'click'; right_click = 'contextmenu'; double_click = 'dblclick'; move = $null }[$action]
    if ($want) { [void](Wait-Until 800 { Pump; $events | Where-Object kind -eq $want }) } else { Start-Sleep -Milliseconds 500 }
    Pump
    $seen = @($events)
    $first = $seen | Where-Object kind -eq $want | Select-Object -First 1
    $did, $why = $false, ''
    if (-not $a.Acted) { $why = 'no action' }
    elseif ($action -eq 'move') { $did = $seen.Count -eq 0; $why = if ($did) { '' } else { 'the page saw a click' } }
    elseif (-not $first) { $why = "no $want seen" }
    elseif ($first.hit -ne $t.i) { $why = if ($first.hit -lt 0) { 'on no target' } else { 'on another target' } }
    elseif ($action -eq 'click' -and ($seen | Where-Object kind -eq 'dblclick')) { $why = 'a double click' }
    elseif ($a.Record.outcome -ne $action) { $why = "logged as $($a.Record.outcome)" }
    else { $did = $true }
    Add-Result $check $app $s $action $t.type $a $did $why
}

# --- File Explorer and VS Code: our own files, found by their names -------

$work = Join-Path $env:TEMP ('hootkey-check-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
$folder = Join-Path $work 'explorer'
$project = Join-Path $work 'project'
$codeData = Join-Path $work 'code-data'
$codeExtensions = Join-Path $work 'code-extensions'
$chromeData = Join-Path $work 'chrome'

function Named([IntPtr]$w, [string]$name, $type, [int]$ms = 5000) {
    $root = $UIA::FromHandle($w)
    $cond = [System.Windows.Automation.AndCondition]::new(
        [System.Windows.Automation.PropertyCondition]::new($UIA::ControlTypeProperty, $type),
        [System.Windows.Automation.PropertyCondition]::new($UIA::NameProperty, $name))
    $el = Wait-Until $ms { $root.FindFirst('Descendants', $cond) }
    if (-not $el) { throw "No $($type.ProgrammaticName) of ours in the window." }
    $el
}

function Selected($el) {
    try { $el.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Current.IsSelected } catch { $false }
}

# An action on an element. An element inside it with an action of its own
# has a hint of its own too (D-040), such as the label in each row of VS
# Code's file list, which has Invoke. Landing on that one's centre counts,
# and is marked as inner.
function Element-Action($app, $s, $el, [string]$action) {
    $b = $el.Current.BoundingRectangle
    $cx = $b.X + $b.Width / 2; $cy = $b.Y + $b.Height / 2
    $cond = [System.Windows.Automation.AndCondition]::new(
        [System.Windows.Automation.PropertyCondition]::new($UIA::IsControlElementProperty, $true),
        [System.Windows.Automation.PropertyCondition]::new($UIA::IsInvokePatternAvailableProperty, $true))
    $inner = @($el.FindAll('Descendants', $cond) | ForEach-Object {
            $r = $_.Current.BoundingRectangle
            [pscustomobject]@{ X = $r.X + $r.Width / 2; Y = $r.Y + $r.Height / 2 } })
    $a = Invoke-Action $cx $cy $b.Width $b.Height $action
    if ([math]::Abs($a.Dx) -gt 1 -or [math]::Abs($a.Dy) -gt 1) {
        foreach ($c in $inner) {
            $dx = $a.Dx + $cx - $c.X; $dy = $a.Dy + $cy - $c.Y
            if ([math]::Abs($dx) -le 1 -and [math]::Abs($dy) -le 1) { $a.Dx = $dx; $a.Dy = $dy; $a.Inner = $true; break }
        }
    }
    $a
}

# Menus: the process's visible top-level windows, and the menus inside the
# window (VS Code draws its own). One opened if either grew.
function Menu-State([IntPtr]$w) {
    $cond = [System.Windows.Automation.PropertyCondition]::new($UIA::ControlTypeProperty, $CT::Menu)
    [pscustomobject]@{
        Windows = @([HootkeyCheck.Win]::Visible($null, [HootkeyCheck.Win]::Pid($w)))
        Menus = $UIA::FromHandle($w).FindAll('Descendants', $cond).Count
    }
}
function Menu-Opened([IntPtr]$w, $before) {
    $now = @([HootkeyCheck.Win]::Visible($null, [HootkeyCheck.Win]::Pid($w)) |
            Where-Object { $before.Windows -notcontains $_ -and [HootkeyCheck.Win]::Class($_) -ne 'tooltips_class32' })
    if ($now.Count) { return $true }
    (Menu-State $w).Menus -gt $before.Menus
}

function Close-Menu([IntPtr]$w, $before) {
    Press $ESC
    [void](Wait-Until 1500 { -not (Menu-Opened $w $before) })
}

function Explorer-Round($s, [int]$i) {
    Move-ToScreen $explorer $s
    Assert-Physical $explorer
    $view = { foreach ($x in $shell.Windows()) { if ([long]$x.HWND -eq $explorer.ToInt64()) { return $x } } }
    $sw = Wait-Until 5000 { & $view }
    if (-not $sw) { throw 'File Explorer''s window isn''t among the shell''s windows.' }
    if ($sw.Document.Folder.Self.Path -ne $folder) {
        $sw.Navigate2($folder)
        [void](Wait-Until 5000 { (& $view).Document.Folder.Self.Path -eq $folder })
    }
    Start-Sleep -Seconds 2 # its walk

    $el = Named $explorer "c$i" $CT::ListItem
    $a = Element-Action 'explorer' $s $el 'click'
    $did = [bool](Wait-Until 1500 { Selected $el })
    Add-Result 'actions' 'explorer' $s 'click' 'file' $a ($did -and $a.Record.outcome -eq 'click') $(if (-not $did) { 'not selected' })
    Start-Sleep -Milliseconds 400

    $before = Menu-State $explorer
    $el = Named $explorer "r$i" $CT::ListItem
    $a = Element-Action 'explorer' $s $el 'right_click'
    $menu = [bool](Wait-Until 2000 { Menu-Opened $explorer $before })
    $did = $menu -and (Selected $el)
    Add-Result 'actions' 'explorer' $s 'right_click' 'file' $a ($did -and $a.Record.outcome -eq 'right_click') $(if (-not $menu) { 'no menu' } elseif (-not $did) { 'not selected' })
    if ($menu) { Close-Menu $explorer $before }
    Start-Sleep -Milliseconds 400

    $into = Join-Path $folder "d$i"
    $a = Element-Action 'explorer' $s (Named $explorer "d$i" $CT::ListItem) 'double_click'
    $did = [bool](Wait-Until 3000 { (& $view).Document.Folder.Self.Path -eq $into })
    Add-Result 'actions' 'explorer' $s 'double_click' 'folder' $a ($did -and $a.Record.outcome -eq 'double_click') $(if (-not $did) { 'not opened' })
    (& $view).Navigate2($folder)
    [void](Wait-Until 5000 { (& $view).Document.Folder.Self.Path -eq $folder })
    Start-Sleep -Seconds 2 # its walk

    $el = Named $explorer "m$i" $CT::ListItem
    $was = Selected $el
    $a = Element-Action 'explorer' $s $el 'move'
    Start-Sleep -Milliseconds 500
    $same = (Selected $el) -eq $was
    Add-Result 'actions' 'explorer' $s 'move' 'file' $a ($same -and $a.Record.outcome -eq 'move') $(if (-not $same) { 'selection changed' })
    Start-Sleep -Milliseconds 400
}

function Code-Tab([string]$file, [bool]$preview) {
    $cond = [System.Windows.Automation.PropertyCondition]::new($UIA::ControlTypeProperty, $CT::TabItem)
    foreach ($t in $UIA::FromHandle($code).FindAll('Descendants', $cond)) {
        $n = $t.Current.Name
        if ($n.StartsWith($file) -and ($n -match '\bpreview\b') -eq $preview) { return $true }
    }
    $false
}

function Code-Round($s, [int]$i) {
    Move-ToScreen $code $s
    Assert-Physical $code
    Start-Sleep -Seconds 2 # its walk

    $a = Element-Action 'vscode' $s (Named $code "c$i.txt" $CT::TreeItem) 'click'
    $did = [bool](Wait-Until 3000 { Code-Tab "c$i.txt" $true })
    Add-Result 'actions' 'vscode' $s 'click' 'file' $a ($did -and $a.Record.outcome -eq 'click') $(if (-not $did) { 'no preview tab' })
    Start-Sleep -Milliseconds 400

    $before = Menu-State $code
    $a = Element-Action 'vscode' $s (Named $code "r$i.txt" $CT::TreeItem) 'right_click'
    $menu = [bool](Wait-Until 2000 { Menu-Opened $code $before })
    Add-Result 'actions' 'vscode' $s 'right_click' 'file' $a ($menu -and $a.Record.outcome -eq 'right_click') $(if (-not $menu) { 'no menu' })
    if ($menu) { Close-Menu $code $before }
    Start-Sleep -Milliseconds 400

    $a = Element-Action 'vscode' $s (Named $code "d$i.txt" $CT::TreeItem) 'double_click'
    $did = [bool](Wait-Until 3000 { Code-Tab "d$i.txt" $false })
    Add-Result 'actions' 'vscode' $s 'double_click' 'file' $a ($did -and $a.Record.outcome -eq 'double_click') $(if (-not $did) { 'no kept tab' })
    Start-Sleep -Milliseconds 400

    $a = Element-Action 'vscode' $s (Named $code "m$i.txt" $CT::TreeItem) 'move'
    Start-Sleep -Milliseconds 300
    Add-Result 'actions' 'vscode' $s 'move' 'file' $a ($a.Record.outcome -eq 'move') ''
    Start-Sleep -Milliseconds 400
}

# --- The run ---------------------------------------------------------------

$logFrom = Log-Length
$capsBefore = [console]::CapsLock
$cursor = Cursor
$hootkey = $null
$canvas = $null
$explorer = $null
$code = $null
$shell = $null
try {
    New-Item -ItemType Directory -Force $folder, $project, (Join-Path $codeData 'User') | Out-Null
    foreach ($i in 1..3) {
        foreach ($n in "c$i", "r$i", "m$i") { Set-Content (Join-Path $folder $n) '' }
        New-Item -ItemType Directory (Join-Path $folder "d$i") | Out-Null
        foreach ($n in "c$i", "r$i", "d$i", "m$i") { Set-Content (Join-Path $project "$n.txt") "$n" }
    }
    @{
        'security.workspace.trust.enabled' = $false; 'workbench.startupEditor' = 'none'
        'workbench.tips.enabled' = $false; 'workbench.enableExperiments' = $false
        'telemetry.telemetryLevel' = 'off'; 'update.mode' = 'none'; 'extensions.autoCheckUpdates' = $false
        'extensions.ignoreRecommendations' = $true; 'window.restoreWindows' = 'none'; 'git.enabled' = $false
        'workbench.list.openMode' = 'singleClick'; 'workbench.editor.enablePreview' = $true
        'chat.disableAIFeatures' = $true; 'workbench.secondarySideBar.defaultVisibility' = 'hidden'
    } | ConvertTo-Json | Set-Content (Join-Path $codeData 'User\settings.json')

    $hootkey = Start-Process -FilePath $Exe -WorkingDirectory $repo -PassThru
    Start-Sleep -Seconds 4
    $chromeArgs = @("--user-data-dir=`"$chromeData`"", '--no-first-run', '--no-default-browser-check',
        '--disable-extensions', '--disable-sync', '--disable-features=Translate', '--lang=en-US')
    $canvas = Open-Window 'Chrome_WidgetWin_1' $chromeData $chromeExe ($chromeArgs + "--app=$base/canvas.html")

    if ($Check -ne 'actions') {
        foreach ($s in $screens) {
            $p = Show-Page $canvas 'canvas' $s
            Start-Sleep -Seconds 4 # walks, gaps and the background loop
            # Fewer than all: spread over the page's rows.
            $n = [math]::Min($Buttons, $p.Targets.Count)
            $some = @(0..($n - 1) | ForEach-Object { $p.Targets[[int][math]::Floor($_ * $p.Targets.Count / $n)] })
            foreach ($t in $some) {
                Page-Action 'canvas' 'canvas' $s $p $t 'click'
                Start-Sleep -Milliseconds 250
            }
            $mine = @($results | Where-Object { $_.check -eq 'canvas' -and $_.display -eq (Display $s) })
            '{0}: {1} of {2} canvas buttons clicked' -f (Display $s), @($mine | Where-Object ok).Count, $mine.Count
        }
    }

    if ($Check -ne 'canvas') {
        $elements = Open-Window 'Chrome_WidgetWin_1' $chromeData $chromeExe ($chromeArgs + "--app=$base/elements.html")
        $i = 0
        foreach ($s in $screens) {
            $p = Show-Page $elements 'elements' $s
            Start-Sleep -Seconds 2
            $pick = { param($type, $n) @($p.Targets | Where-Object type -eq $type)[$n] }
            Page-Action 'actions' 'chrome' $s $p (& $pick 'button' (10 + $i)) 'click'
            Page-Action 'actions' 'chrome' $s $p (& $pick 'link' $i) 'right_click'
            Page-Action 'actions' 'chrome' $s $p (& $pick 'tab' (1 + $i)) 'double_click'
            Page-Action 'actions' 'chrome' $s $p (& $pick 'list_item' (2 + $i)) 'move'
            $p = Show-Page $canvas 'canvas' $s
            Start-Sleep -Seconds 3
            Page-Action 'actions' 'canvas' $s $p $p.Targets[(17 + 31 * $i) % $p.Targets.Count] 'click'
            $i++
        }

        $shell = New-Object -ComObject Shell.Application
        $explorer = Open-Window 'CabinetWClass' $null 'explorer.exe' @("`"$folder`"")
        Start-Sleep -Seconds 3
        $i = 1
        foreach ($s in $screens) { Explorer-Round $s $i; $i++ }

        $code = Open-Window 'Chrome_WidgetWin_1' $codeData $codeExe @(
            "--user-data-dir `"$codeData`"", "--extensions-dir `"$codeExtensions`"", '--new-window', "`"$project`"")
        [void](Named $code 'c1.txt' $CT::TreeItem 30000)
        $i = 1
        foreach ($s in $screens) { Code-Round $s $i; $i++ }
    }
}
finally {
    if ($hootkey) { & $Exe quit; Start-Sleep -Seconds 2 }
    foreach ($w in $ours) { [void][HootkeyCheck.Win]::PostMessageW($w, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) } # WM_CLOSE
    Start-Sleep -Seconds 3
    # Our Chrome and VS Code, by their profile folders, if they're still up.
    Get-CimInstance Win32_Process -Filter "Name='chrome.exe' OR Name='Code.exe'" |
        Where-Object { $_.CommandLine -and $_.CommandLine.Contains($work) } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    $server.Stop()
    [void][HootkeyCheck.Win]::SetCursorPos($cursor.X, $cursor.Y)
    if ([console]::CapsLock -ne $capsBefore) { Write-Warning 'Caps Lock changed: a press was missed.' }
    Start-Sleep -Seconds 1
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    if (Test-Path $work) { Write-Warning "Couldn't remove $work." }
    $results | ForEach-Object { $_ | ConvertTo-Json -Compress } | Set-Content $Out
}

# --- What it found ---------------------------------------------------------

''
"Results: $Out"
$canvasRows = @($results | Where-Object check -eq 'canvas')
if ($canvasRows) {
    ''
    'Canvas page: buttons whose hint clicked them, by monitor (bar: 95 of 100 on each)'
    $canvasRows | Group-Object display | ForEach-Object {
        $g = $_.Group
        $miss = @($g | Where-Object { -not $_.ok } | Group-Object why | ForEach-Object { '{0} {1}' -f $_.Count, $_.Name }) -join ', '
        '  {0} ({1:P0}): {2} of {3}; on vision hints {4}, accessibility {5}{6}' -f $_.Name, $g[0].scale,
            @($g | Where-Object ok).Count, $g.Count, @($g | Where-Object source -eq 'vision').Count,
            @($g | Where-Object source -eq 'a11y').Count, $(if ($miss) { "; missed: $miss" })
    }
}
$actionRows = @($results | Where-Object check -eq 'actions')
if ($actionRows) {
    ''
    'Actions: done and within 1 px of the target''s centre (the canvas click: on its button)'
    $actionRows | Format-Table app, display, action, kind, ok, why, dx, dy, inner, source, keys -AutoSize | Out-String -Width 160
    foreach ($act in 'click', 'right_click', 'double_click', 'move') {
        $g = @($actionRows | Where-Object action -eq $act)
        if ($g) { '  {0}: {1} of {2}' -f $act, @($g | Where-Object ok).Count, $g.Count }
    }
    '  all: {0} of {1}' -f @($actionRows | Where-Object ok).Count, $actionRows.Count
}

$run = Join-Path $env:TEMP 'hootkey-check-run.jsonl'
Log-Since $logFrom | Set-Content $run
& $Exe report $run | Out-String
Remove-Item $run
