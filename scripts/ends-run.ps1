# SPDX-License-Identifier: GPL-3.0-or-later
# What ends a hint session, and a label whose window changed under it
# clicking nothing (D-064), driven on Windows as `drive ends` does on the Mac
# (crates/hootkey/examples/drive.rs). Run it from PowerShell 7 on the Windows
# host, with the machine unlocked and Hootkey not running, after
# `scripts/win-build.sh --release`:
#
#   .\scripts\ends-run.ps1 [-Exe <path>] [-Out <file.jsonl>] [-DryRun]
#
# -Exe defaults to out\windows\hootkey.exe, where win-build.sh puts it. A
# native `cargo build --release` puts it in target\release instead.
#
# It starts Hootkey, opens three windows of its own (A, B and C) on the
# primary display, and drives 14 cases with injected keys (keybd_event) and
# mouse (SendInput):
#   - a click with no hints up, twice: no invoke line, and the click reaches
#     the window;
#   - a pick with nothing changed: `click`, on its button;
#   - a label's last key and the hotkey back to back: `click`, and the new
#     hints stay up until Esc (`cancel`), since Hootkey's own click is marked;
#   - a click, the wheel and the horizontal wheel with hints up: `mouse`, and
#     the click reaches the window;
#   - mouse moves only: the hints stay up until Esc (`cancel`);
#   - another window of the same app to the front: `app`;
#   - a label typed after its window moved, after another window went above
#     its point without being activated, or after its window closed: `stale`,
#     and nothing clicked;
#   - a move (Alt) with nothing changed: `move`, within 1 px of the centre;
#   - a pick at the end: `click`.
# Each `stale` case leaves one of its own windows under the label's point, so
# a click that wrongly went through would land there, not on yours.
#
# How it knows the label: hints are ranked by their distance from the
# cursor, so with the cursor a few pixels from a button's centre, its hint
# gets the first label: A, AA or AAA, by how many hints there are. It types A
# until the invoke is logged. That takes the default hotkey (Caps Lock), the
# default alphabet's first key (A), and Alt for a move.
#
# It records outcomes, key and hint counts, mark_ms and executable names:
# never titles or text. -Out gets one JSON line per case. Hootkey's own
# invoke lines go to invokes.jsonl as always.
#
# -DryRun compiles the driver and prints what it would use, and opens no
# window.
#
# Keep off the keyboard and mouse while it runs: about 40 seconds.
#Requires -Version 7
param(
    [string]$Exe,
    [string]$Out,
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'

$repo = Split-Path $PSScriptRoot -Parent
if (-not $Exe) { $Exe = Join-Path $repo 'out\windows\hootkey.exe' }
if (-not $Out) { $Out = Join-Path $env:TEMP ('hootkey-ends-{0:yyyyMMdd-HHmmss}.jsonl' -f (Get-Date)) }
$invokes = Join-Path $env:LOCALAPPDATA 'Hootkey\logs\invokes.jsonl'

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing, System.Drawing.Primitives, System.Windows.Forms.Primitives,
    System.ComponentModel.Primitives, System.Console, System.Linq, System.Collections, System.Text.RegularExpressions,
    System.Threading, System.Threading.Thread, System.Runtime.InteropServices, System.Private.CoreLib, System.Runtime -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text.RegularExpressions;
using System.Threading;
using System.Windows.Forms;

namespace HootkeyEnds {

public static class W {
    [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr c);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr w, uint flags);
    [DllImport("user32.dll", SetLastError = true)] public static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X; public int Y; }
    [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT {
        public int dx; public int dy; public int mouseData; public uint dwFlags; public uint time; public UIntPtr dwExtraInfo;
    }
    [StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public MOUSEINPUT mi; }

    // SetWindowPos flags.
    public const uint NOSIZE = 0x1, NOZORDER = 0x4, NOACTIVATE = 0x10;
}

// The driver's windows, on a thread of their own, in physical pixels. A has
// three buttons and room to click, C one button, and B comes up to take the
// front. Every click, button-down and wheel they see is noted.
public class Target {
    public Form A, B, C;
    public Button[] Ab = new Button[3];
    public Button Cb;
    public Rectangle Work;
    public ManualResetEvent Ready = new ManualResetEvent(false);
    readonly List<string> events = new List<string>();
    readonly object gate = new object();

    public void Log(string s) { lock (gate) events.Add(s); }
    public int Count { get { lock (gate) return events.Count; } }
    public List<string> Since(int n) { lock (gate) return events.GetRange(n, events.Count - n); }

    public void Run() {
        W.SetThreadDpiAwarenessContext(new IntPtr(-4)); // per monitor v2
        Application.EnableVisualStyles();
        Work = Screen.PrimaryScreen.WorkingArea;
        C = MakeForm("Hootkey ends-run C", Work.X + 900, Work.Y + 120, 420, 260);
        Cb = MakeButton(C, "C", "CB", 40, 40);
        A = MakeForm("Hootkey ends-run A", Work.X + 120, Work.Y + 120, 720, 460);
        for (int i = 0; i < 3; i++) Ab[i] = MakeButton(A, "A", "B" + (i + 1), 40, 40 + 110 * i);
        A.MouseDown += (s, e) => Log("A down");
        A.MouseWheel += (s, e) => Log("A wheel");
        C.MouseDown += (s, e) => Log("C down");
        A.Shown += (s, e) => Ready.Set();
        C.Show();
        Application.Run(A);
    }

    Form MakeForm(string title, int x, int y, int w, int h) {
        var f = new Form();
        f.Text = title;
        f.StartPosition = FormStartPosition.Manual;
        f.AutoScaleMode = AutoScaleMode.None;
        f.Bounds = new Rectangle(x, y, w, h);
        f.BackColor = Color.White;
        return f;
    }

    Button MakeButton(Form f, string form, string name, int x, int y) {
        var b = new Button();
        b.Text = name;
        b.Bounds = new Rectangle(x, y, 180, 56);
        b.Click += (s, e) => Log("click " + form + "." + name);
        f.Controls.Add(b);
        return b;
    }

    public void ShowB() {
        B = MakeForm("Hootkey ends-run B", Work.X + 900, Work.Y + 460, 360, 220);
        B.Show();
        B.Activate();
    }

    public T On<T>(Func<T> f) { return (T)A.Invoke(f); }
    public void Do(Action a) { A.Invoke(a); }
    public Point Center(Control c) {
        return On(() => { var r = c.RectangleToScreen(c.ClientRectangle); return new Point(r.X + r.Width / 2, r.Y + r.Height / 2); });
    }
    public Point ClientToScreen(Control c, int x, int y) { return On(() => c.PointToScreen(new Point(x, y))); }
    public Rectangle Bounds(Form f) { return On(() => f.Bounds); }
    public IntPtr Handle(Form f) { return On(() => f.Handle); }
}

// What it keeps of an invoke line.
public class Line {
    public string Outcome = "?", TargetExe;
    public int Keys = -1, Hints = -1;
    public double? Mark;
}

public class Result {
    public string Case { get; set; }
    public bool Ok { get; set; }
    public string Outcomes { get; set; }
    public int[] Hints { get; set; }
    public double[] MarkMs { get; set; }
    public string Detail { get; set; }
}

public static class Driver {
    static string invokes;
    static Target t;
    public static List<Result> Results = new List<Result>();
    static readonly byte[] CAPS = { 0x14, 0x3A }, KA = { 0x41, 0x1E }, ESC = { 0x1B, 0x01 }, ALT = { 0x12, 0x38 };
    const uint MOVE = 0x1, LEFTDOWN = 0x2, LEFTUP = 0x4, WHEEL = 0x800, HWHEEL = 0x1000;

    static void Key(byte[] k, bool up) { W.keybd_event(k[0], k[1], up ? 2u : 0u, UIntPtr.Zero); }
    static void Press(byte[] k) { Key(k, false); Thread.Sleep(30); Key(k, true); }
    static void Mouse(uint flags, int data, int dx, int dy) {
        var i = new W.INPUT[1];
        i[0].type = 0; // INPUT_MOUSE
        i[0].mi.dx = dx; i[0].mi.dy = dy; i[0].mi.mouseData = data; i[0].mi.dwFlags = flags;
        W.SendInput(1, i, Marshal.SizeOf(typeof(W.INPUT)));
    }
    static void Click() { Mouse(LEFTDOWN, 0, 0, 0); Thread.Sleep(30); Mouse(LEFTUP, 0, 0, 0); }

    // invokes.jsonl is kept open by Hootkey, so it is read through a shared handle.
    static long LogLength() {
        try { using (var fs = new FileStream(invokes, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete)) return fs.Length; }
        catch { return 0; }
    }
    // Whether it has got a line since it was `from` long. A full one is renamed
    // to invokes.1.jsonl, and the next line starts a new, shorter one.
    static bool Changed(long from) { long n = LogLength(); return n > 0 && n != from; }
    static string ReadFrom(string path, long from) {
        using (var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete)) {
            fs.Seek(from, SeekOrigin.Begin);
            return new StreamReader(fs).ReadToEnd();
        }
    }
    static List<Line> LinesSince(long from) {
        var lines = new List<Line>();
        var text = LogLength() >= from ? ReadFrom(invokes, from)
            : ReadFrom(Path.ChangeExtension(invokes, "1.jsonl"), from) + ReadFrom(invokes, 0);
        foreach (var s in text.Split('\n')) if (s.Trim().Length > 0) lines.Add(Parse(s));
        return lines;
    }
    static Line Parse(string s) {
        var l = new Line();
        var m = Regex.Match(s, "\"outcome\":\"([a-z_]+)\""); if (m.Success) l.Outcome = m.Groups[1].Value;
        m = Regex.Match(s, "\"keys\":(\\d+)"); if (m.Success) l.Keys = int.Parse(m.Groups[1].Value);
        m = Regex.Match(s, "\"hints\":(\\d+)"); if (m.Success) l.Hints = int.Parse(m.Groups[1].Value);
        m = Regex.Match(s, "\"mark_ms\":([0-9.eE+-]+)"); if (m.Success) l.Mark = double.Parse(m.Groups[1].Value, CultureInfo.InvariantCulture);
        m = Regex.Match(s, "\"target_exe\":\"([^\"]*)\""); if (m.Success) l.TargetExe = m.Groups[1].Value;
        return l;
    }
    static bool WaitUntil(int ms, Func<bool> cond) {
        var until = DateTime.UtcNow.AddMilliseconds(ms);
        while (DateTime.UtcNow < until) { if (cond()) return true; Thread.Sleep(20); }
        return cond();
    }
    static Point Cursor() { W.POINT p; W.GetCursorPos(out p); return new Point(p.X, p.Y); }
    static IntPtr Front() { return W.GetAncestor(W.GetForegroundWindow(), 2); } // GA_ROOT
    static Point Near(Control c) { var p = t.Center(c); return new Point(p.X + 3, p.Y + 2); }

    // The cursor at `at`, the hotkey, and time for the hints to show and be marked.
    static long Hints(Point at) {
        W.SetCursorPos(at.X, at.Y);
        Thread.Sleep(150);
        long from = LogLength();
        Press(CAPS);
        Thread.Sleep(400);
        return from;
    }
    // Types A, with `mod` held, until an invoke line comes. The keys typed, or -1.
    static int Type(long from, byte[] mod) {
        for (int k = 1; k <= 4; k++) {
            if (mod != null) Key(mod, false);
            Press(KA);
            if (mod != null) Key(mod, true);
            if (WaitUntil(300, () => Changed(from))) return k;
        }
        return -1;
    }
    static string Outcomes(List<Line> ls) { return string.Join(",", ls.Select(l => l.Outcome)); }
    static string Ev(List<string> e) { return e.Count == 0 ? "-" : string.Join("; ", e); }
    static string Ln(List<Line> ls) {
        return string.Join(" | ", ls.Select(l => string.Format("{0} keys={1} hints={2} mark_ms={3} target={4}",
            l.Outcome, l.Keys, l.Hints, l.Mark.HasValue ? l.Mark.Value.ToString("0.###", CultureInfo.InvariantCulture) : "-", l.TargetExe ?? "-")));
    }
    static void Check(string name, bool ok, List<Line> ls, string detail) {
        Results.Add(new Result {
            Case = name, Ok = ok, Outcomes = Outcomes(ls), Detail = detail,
            Hints = ls.Where(l => l.Hints >= 0).Select(l => l.Hints).ToArray(),
            MarkMs = ls.Where(l => l.Mark.HasValue).Select(l => l.Mark.Value).ToArray(),
        });
        Console.WriteLine(string.Format("{0,-5} {1,-34} {2}", ok ? "ok" : "FAIL", name, detail));
    }

    // Brings A to the front with a click on its empty area, with no hints up:
    // that logs no invoke.
    static void FrontA(string name) {
        var empty = t.ClientToScreen(t.A, 560, 360);
        W.SetCursorPos(empty.X, empty.Y);
        Thread.Sleep(100);
        long f = LogLength();
        int ev = t.Count;
        Click();
        Thread.Sleep(1500); // the walk of the new window in front
        var ls = LinesSince(f);
        bool front = Front() == t.Handle(t.A);
        var e = t.Since(ev);
        Check(name, ls.Count == 0 && front && e.Contains("A down"),
            ls, string.Format("lines: {0}; A in front: {1}; app: {2}", ls.Count, front, Ev(e)));
    }

    public static void Run(string invokesPath) {
        invokes = invokesPath;
        W.SetThreadDpiAwarenessContext(new IntPtr(-4));
        var start = Cursor();
        t = new Target();
        var ui = new Thread(t.Run);
        ui.SetApartmentState(ApartmentState.STA);
        ui.IsBackground = true;
        ui.Start();
        if (!t.Ready.WaitOne(10000)) throw new Exception("the driver's windows didn't show");
        Thread.Sleep(800);
        var hA = t.Handle(t.A);
        var hC = t.Handle(t.C);
        var rA = t.Bounds(t.A);
        var rC = t.Bounds(t.C);
        try {
            FrontA("no hints: a click does nothing");

            // A pick with nothing changed clicks its target.
            long from = Hints(Near(t.Ab[0]));
            int ev = t.Count;
            int keys = Type(from, null);
            Thread.Sleep(300);
            var ls = LinesSince(from);
            var e = t.Since(ev);
            Check("pick, nothing changed", Outcomes(ls) == "click" && e.Contains("click A.B1"), ls, Ln(ls) + "; app: " + Ev(e));
            int n = keys > 0 ? keys : 2;

            // A pick's own click doesn't end the next hotkey's hints: the last
            // label key and the hotkey back to back.
            from = Hints(Near(t.Ab[1]));
            ev = t.Count;
            for (int i = 1; i < n; i++) { Press(KA); Thread.Sleep(80); }
            Key(KA, false); Thread.Sleep(15); Key(KA, true); Key(CAPS, false); Thread.Sleep(15); Key(CAPS, true);
            Thread.Sleep(800);
            var l1 = LinesSince(from);
            Press(ESC);
            Thread.Sleep(400);
            ls = LinesSince(from);
            e = t.Since(ev);
            Check("pick, then hotkey at once", Outcomes(l1) == "click" && Outcomes(ls) == "click,cancel" && e.Contains("click A.B2"),
                ls, "before Esc: " + Outcomes(l1) + "; all: " + Ln(ls) + "; app: " + Ev(e));

            var empty = t.ClientToScreen(t.A, 560, 360);

            // A click ends the hints, and reaches the app.
            from = Hints(empty);
            ev = t.Count;
            Click();
            Thread.Sleep(500);
            ls = LinesSince(from);
            e = t.Since(ev);
            Check("click ends (mouse)", Outcomes(ls) == "mouse" && e.Contains("A down"), ls, Ln(ls) + "; app: " + Ev(e));

            // The wheel ends them.
            from = Hints(empty);
            ev = t.Count;
            Mouse(WHEEL, -120, 0, 0);
            Thread.Sleep(500);
            ls = LinesSince(from);
            Check("wheel ends (mouse)", Outcomes(ls) == "mouse", ls, Ln(ls) + "; app: " + Ev(t.Since(ev)));

            // The horizontal wheel ends them.
            from = Hints(empty);
            ev = t.Count;
            Mouse(HWHEEL, 120, 0, 0);
            Thread.Sleep(500);
            ls = LinesSince(from);
            Check("horizontal wheel ends (mouse)", Outcomes(ls) == "mouse", ls, Ln(ls) + "; app: " + Ev(t.Since(ev)));

            // Moves don't; Esc then cancels.
            from = Hints(empty);
            for (int i = 0; i < 6; i++) { Mouse(MOVE, 0, 8, 4); Thread.Sleep(60); }
            Thread.Sleep(800);
            l1 = LinesSince(from);
            Press(ESC);
            Thread.Sleep(400);
            ls = LinesSince(from);
            Check("moves don't end them", l1.Count == 0 && Outcomes(ls) == "cancel", ls, "before Esc: " + l1.Count + " lines; " + Ln(ls));

            // Another window in front ends them (app).
            from = Hints(Near(t.Ab[0]));
            t.Do(t.ShowB);
            WaitUntil(1500, () => Changed(from));
            Thread.Sleep(200);
            ls = LinesSince(from);
            var hB = t.Handle(t.B);
            Check("another window in front (app)", Outcomes(ls) == "app" && Front() == hB, ls, Ln(ls) + "; B in front: " + (Front() == hB));
            t.Do(() => t.B.Close());
            Thread.Sleep(300);
            FrontA("A back in front, no hints up");

            // A label whose window moved clicks nothing (stale). A goes left, so
            // that a click at the label's point would land on A's empty area.
            var p = Near(t.Ab[0]);
            from = Hints(p);
            ev = t.Count;
            W.SetWindowPos(hA, IntPtr.Zero, rA.X - 100, rA.Y, 0, 0, W.NOSIZE | W.NOZORDER | W.NOACTIVATE);
            Thread.Sleep(300);
            Type(from, null);
            Thread.Sleep(300);
            ls = LinesSince(from);
            e = t.Since(ev);
            bool moved = Cursor() != p;
            Check("window moved, label (stale)", Outcomes(ls) == "stale" && !e.Any(x => x.StartsWith("click")) && !moved,
                ls, Ln(ls) + "; app: " + Ev(e) + "; cursor moved: " + moved);
            W.SetWindowPos(hA, IntPtr.Zero, rA.X, rA.Y, 0, 0, W.NOSIZE | W.NOZORDER | W.NOACTIVATE);
            Thread.Sleep(1500);

            // A label with another window above its point now clicks nothing
            // (stale). C goes to the top without being activated.
            var b2 = t.Center(t.Ab[1]);
            from = Hints(Near(t.Ab[1]));
            ev = t.Count;
            W.SetWindowPos(hC, IntPtr.Zero, b2.X - 150, b2.Y - 100, 0, 0, W.NOSIZE | W.NOACTIVATE); // HWND_TOP
            Thread.Sleep(300);
            bool aFront = Front() == hA;
            Type(from, null);
            Thread.Sleep(300);
            ls = LinesSince(from);
            e = t.Since(ev);
            Check("window above it, label (stale)", Outcomes(ls) == "stale" && !e.Any(x => x.StartsWith("click")) && aFront,
                ls, Ln(ls) + "; app: " + Ev(e) + "; A still in front: " + aFront);
            W.SetWindowPos(hC, IntPtr.Zero, rC.X, rC.Y, 0, 0, W.NOSIZE | W.NOZORDER | W.NOACTIVATE);
            Thread.Sleep(1500);

            // A label whose window closed, not the one in front, clicks nothing
            // (stale). C first goes over A's empty area, so that a click there
            // would land on A.
            W.SetWindowPos(hC, IntPtr.Zero, rA.X + 280, rA.Y + 150, 0, 0, W.NOSIZE | W.NOACTIVATE); // HWND_TOP
            Thread.Sleep(1500);
            from = Hints(Near(t.Cb));
            ev = t.Count;
            t.Do(() => t.C.Close());
            Thread.Sleep(300);
            aFront = Front() == hA;
            Type(from, null);
            Thread.Sleep(300);
            ls = LinesSince(from);
            e = t.Since(ev);
            Check("window closed, label (stale)", Outcomes(ls) == "stale" && !e.Any(x => x.StartsWith("click")) && aFront,
                ls, Ln(ls) + "; app: " + Ev(e) + "; A still in front: " + aFront);
            Thread.Sleep(1000);

            // A move (Alt) with nothing changed moves to its target.
            var c3 = t.Center(t.Ab[2]);
            from = Hints(Near(t.Ab[2]));
            ev = t.Count;
            Type(from, ALT);
            Thread.Sleep(300);
            ls = LinesSince(from);
            e = t.Since(ev);
            var at = Cursor();
            bool within = Math.Abs(at.X - c3.X) <= 1 && Math.Abs(at.Y - c3.Y) <= 1;
            Check("move, nothing changed", Outcomes(ls) == "move" && within && !e.Any(x => x.StartsWith("click")),
                ls, Ln(ls) + "; within 1 px: " + within + "; app: " + Ev(e));

            // After all that, a pick still clicks.
            from = Hints(Near(t.Ab[1]));
            ev = t.Count;
            Type(from, null);
            Thread.Sleep(300);
            ls = LinesSince(from);
            e = t.Since(ev);
            Check("pick again at the end", Outcomes(ls) == "click" && e.Contains("click A.B2"), ls, Ln(ls) + "; app: " + Ev(e));
        } finally {
            try {
                t.Do(() => {
                    if (t.B != null && !t.B.IsDisposed) t.B.Close();
                    if (!t.C.IsDisposed) t.C.Close();
                    t.A.Close();
                });
            } catch { }
            ui.Join(3000);
            W.SetCursorPos(start.X, start.Y);
        }
    }
}
}
'@

if ($DryRun) {
    'Compiled. Would open its windows on the primary display, work area {0} (in this process''s pixels).' -f [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    "Would run $Exe; results to $Out"
    return
}

if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The machine is locked.' }
if (Get-Process hootkey -ErrorAction SilentlyContinue) { throw 'Hootkey is running; quit it first (hootkey quit).' }
if (-not (Test-Path $Exe)) { throw "No $Exe; build it first." }

$capsBefore = [console]::CapsLock
$hootkey = Start-Process -FilePath $Exe -WorkingDirectory $repo -PassThru
Start-Sleep -Seconds 4
try {
    if ($hootkey.HasExited) { throw 'Hootkey exited at start; see its log.' }
    [HootkeyEnds.Driver]::Run($invokes)
} finally {
    & $Exe quit | Out-Null
    Start-Sleep -Seconds 2
    if ([console]::CapsLock -ne $capsBefore) { Write-Warning 'Caps Lock changed: a press was missed.' }
    [HootkeyEnds.Driver]::Results | ForEach-Object { $_ | ConvertTo-Json -Compress } | Set-Content $Out
}

# --- What it found ---------------------------------------------------------

$results = [HootkeyEnds.Driver]::Results
''
"Results: $Out"
'{0} of {1} cases as expected' -f @($results | Where-Object Ok).Count, $results.Count
$marks = @($results | ForEach-Object { $_.MarkMs } | Sort-Object)
$hints = @($results | ForEach-Object { $_.Hints } | Measure-Object -Minimum -Maximum)
if ($marks.Count) {
    [string]::Format([cultureinfo]::InvariantCulture, 'mark_ms: {0:0.00} p50, {1:0.00} to {2:0.00} (n = {3}); hints {4}-{5} a session',
        $marks[[int][math]::Floor(($marks.Count - 1) / 2)], $marks[0], $marks[-1], $marks.Count, $hints.Minimum, $hints.Maximum)
}
