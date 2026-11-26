# What a running process costs while nothing happens: CPU time, and which of
# its threads wake up. For M2's "near zero" (docs/PLAN.md). Run it from
# PowerShell on the Windows host:
#
#   .\scripts\idle-run.ps1 [-Minutes 10] [-Name hootkey] [-Out result.txt]
#       [-SliceSeconds 60]
#
# It only reads: it starts nothing, stops nothing and sends no input. While
# it runs it asks Windows not to sleep or turn the screen off, and changes no
# setting. Keep off the keyboard and mouse, with nothing playing or updating
# on any monitor. It measures in slices, and counts only those without input
# and without a lock at their end, so coming back early spoils only those.
# The table and the wakeups below it cover the whole run.
#
# The share of a core comes from each thread's cycle counter. CPU time isn't
# used: Windows counts it in ticks of 15.6 ms, and reads 0 for threads that
# wake often and briefly (docs/PLAN.md). Wakeups are context switches, from
# Windows' performance counters, which take a while to read.
param([double]$Minutes = 10, [string]$Name = 'hootkey', [int]$SettleSeconds = 20, [string]$Out,
    [int]$SliceSeconds = 60)
$ErrorActionPreference = 'Stop'

Add-Type -Namespace HootkeyIdle -Name Native -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern IntPtr OpenThread(uint access, bool inherit, uint id);
[DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
[DllImport("kernelbase.dll")] public static extern int GetThreadDescription(IntPtr h, out IntPtr text);
[DllImport("kernel32.dll")] public static extern IntPtr LocalFree(IntPtr p);
[DllImport("ntdll.dll")] public static extern int NtQueryInformationThread(IntPtr h, int cls, out IntPtr v, int len, IntPtr ret);
[DllImport("kernel32.dll")] public static extern bool QueryThreadCycleTime(IntPtr h, out ulong c);
[DllImport("kernel32.dll")] public static extern IntPtr GetCurrentThread();
[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint flags);
[DllImport("user32.dll")] public static extern bool GetLastInputInfo(ref LASTINPUTINFO i);
[StructLayout(LayoutKind.Sequential)] public struct LASTINPUTINFO { public uint Size; public uint Tick; }
'@

function LastInput {
    $i = New-Object HootkeyIdle.Native+LASTINPUTINFO
    $i.Size = 8
    [void][HootkeyIdle.Native]::GetLastInputInfo([ref]$i)
    $i.Tick
}

# Cycles per second of a busy thread, the best of five tries.
function CyclesPerSecond {
    $me = [HootkeyIdle.Native]::GetCurrentThread()
    (1..5 | ForEach-Object {
        $a = [uint64]0; $b = [uint64]0
        $w = [Diagnostics.Stopwatch]::StartNew()
        [void][HootkeyIdle.Native]::QueryThreadCycleTime($me, [ref]$a)
        while ($w.ElapsedMilliseconds -lt 200) { }
        [void][HootkeyIdle.Native]::QueryThreadCycleTime($me, [ref]$b)
        ($b - $a) / $w.Elapsed.TotalSeconds
    } | Measure-Object -Maximum).Maximum
}

$p = @(Get-Process $Name)
if ($p.Count -ne 1) { throw "$($p.Count) processes are named $Name; need one." }
$p = $p[0]

function Switches {
    $m = @{}
    Get-CimInstance Win32_PerfRawData_PerfProc_Thread -Filter "IDProcess=$($p.Id)" | ForEach-Object {
        $m[[int]$_.IDThread] = [pscustomobject]@{ N = [uint32]$_.ContextSwitchesPersec; T = [int64]$_.Timestamp_Sys100NS }
    }
    $m
}

$mods = $p.Modules | ForEach-Object {
    $base = $_.BaseAddress.ToInt64()
    [pscustomobject]@{ Name = $_.ModuleName; Base = $base; End = $base + $_.ModuleMemorySize }
}
$threads = @{}
# Opens a thread of the process to read its cycles; a handle keeps working
# after the thread ends, so a thread that ends before the run does is
# counted too.
function Add-Thread([int]$id) {
    $h = [HootkeyIdle.Native]::OpenThread(0x0840, $false, $id) # query
    if ($h -eq [IntPtr]::Zero) { return }
    $start = [IntPtr]::Zero
    [void][HootkeyIdle.Native]::NtQueryInformationThread($h, 9, [ref]$start, [IntPtr]::Size, [IntPtr]::Zero)
    $text = [IntPtr]::Zero
    [void][HootkeyIdle.Native]::GetThreadDescription($h, [ref]$text)
    $desc = if ($text -ne [IntPtr]::Zero) { [Runtime.InteropServices.Marshal]::PtrToStringUni($text) } else { '' }
    [void][HootkeyIdle.Native]::LocalFree($text)
    $a = $start.ToInt64()
    $mod = $mods | Where-Object { $a -ge $_.Base -and $a -lt $_.End } | Select-Object -First 1
    $threads[$id] = [pscustomobject]@{ H = $h; Name = $desc; Module = if ($mod) { $mod.Name } else { '?' } }
}
foreach ($t in $p.Threads) { Add-Thread $t.Id }
$atStart = $threads.Count

# System and display required, until this thread says otherwise or ends.
if ([HootkeyIdle.Native]::SetThreadExecutionState(2147483651) -eq 0) { throw 'Windows refused to stay awake.' }
Start-Sleep -Seconds $SettleSeconds
$s1 = Switches
$c1 = @{}
foreach ($id in $threads.Keys) {
    $c = [uint64]0
    [void][HootkeyIdle.Native]::QueryThreadCycleTime($threads[$id].H, [ref]$c)
    $c1[$id] = $c
}
$clock = [Diagnostics.Stopwatch]::StartNew()
$from = [pscustomobject]@{ T = 0.0; C = $c1; Input = LastInput }
$slices = [System.Collections.Generic.List[object]]::new()
$n = [math]::Max(1, [int][math]::Ceiling($Minutes * 60 / $SliceSeconds))
for ($i = 1; $i -le $n; $i++) {
    $until = [math]::Min($i * $SliceSeconds, $Minutes * 60)
    $wait = $until - $clock.Elapsed.TotalSeconds
    if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]($wait * 1000)) }
    # Threads started since: all their cycles count from here on, in the
    # slice they're first seen in.
    $p.Refresh()
    foreach ($t in $p.Threads) { if (-not $threads.ContainsKey([int]$t.Id)) { Add-Thread $t.Id } }
    $c = @{}
    foreach ($id in $threads.Keys) {
        $v = [uint64]0
        [void][HootkeyIdle.Native]::QueryThreadCycleTime($threads[$id].H, [ref]$v)
        $c[$id] = $v
    }
    $now = [pscustomobject]@{ T = $clock.Elapsed.TotalSeconds; C = $c; Input = LastInput }
    $locked = [bool](Get-Process LogonUI -ErrorAction SilentlyContinue)
    $slices.Add([pscustomobject]@{
        Start = $from.T; End = $now.T; Input = $now.Input -ne $from.Input; Locked = $locked
        Cycles = ($threads.Keys | ForEach-Object { $c[$_] - $from.C[$_] } | Measure-Object -Sum).Sum
    })
    $from = $now
}
$p.Refresh()
$seconds = $clock.Elapsed.TotalSeconds
$c2 = $from.C
$s2 = Switches
[void][HootkeyIdle.Native]::SetThreadExecutionState(2147483648) # as before
$hz = CyclesPerSecond

$rows = foreach ($id in $threads.Keys) {
    $perSec = $null
    if ($s1.ContainsKey($id) -and $s2.ContainsKey($id)) {
        $dt = ($s2[$id].T - $s1[$id].T) / 1e7
        $perSec = [math]::Round(($s2[$id].N - $s1[$id].N) / $dt, 1)
    }
    [pscustomobject]@{
        Thread = $id; Name = $threads[$id].Name; Module = $threads[$id].Module
        WakesPerSec = $perSec; Cycles = $c2[$id] - $c1[$id]
        PercentOfCore = [math]::Round(100 * ($c2[$id] - $c1[$id]) / $hz / $seconds, 4)
    }
}
$total = ($rows | Measure-Object Cycles -Sum).Sum

$still = @($slices | Where-Object { -not $_.Input -and -not $_.Locked })
$stillSeconds = ($still | ForEach-Object { $_.End - $_.Start } | Measure-Object -Sum).Sum
$stillCycles = ($still | Measure-Object Cycles -Sum).Sum

$result = @(
    '{0:yyyy-MM-dd HH:mm}: {1} (pid {2}), {3}' -f (Get-Date), $Name, $p.Id, $p.Path
    '{0:N1} s: {1:N3}% of a core ({2:N1} million cycles, at {3:N2} GHz); {4:N0} MB working set; {5} threads, {6} of them started during the run' -f
        $seconds, (100 * $total / $hz / $seconds), ($total / 1e6), ($hz / 1e9), ($p.WorkingSet64 / 1MB), $threads.Count,
        ($threads.Count - $atStart)
    'By module: ' + (($rows | Group-Object Module | ForEach-Object {
        [pscustomobject]@{ N = $_.Name; P = ($_.Group | Measure-Object PercentOfCore -Sum).Sum }
    } | Where-Object P -gt 0.0005 | Sort-Object P -Descending | ForEach-Object { '{0} {1:N3}%' -f $_.N, $_.P }) -join ', ')
    if ($still.Count) {
        'Still slices: {0} of {1}, {2:N0} s: {3:N3}% of a core' -f
            $still.Count, $slices.Count, $stillSeconds, (100 * $stillCycles / $hz / $stillSeconds)
    } else { 'No slice was still: there was input, or a lock, in every one.' }
    'Per slice, % of a core: ' + (($slices | ForEach-Object {
        '{0:N3}{1}' -f (100 * $_.Cycles / $hz / ($_.End - $_.Start)),
            $(if ($_.Locked) { ' (locked)' } elseif ($_.Input) { ' (input)' } else { '' })
    }) -join ', ')
    ''
    ($rows | Where-Object { $_.WakesPerSec -gt 0.2 -or $_.Cycles -gt $total * 0.01 } | Sort-Object Cycles -Descending |
        Select-Object Thread, Name, Module, WakesPerSec, PercentOfCore | Format-Table -AutoSize | Out-String -Width 160).Trim()
    ''
    ($threads.Values | Group-Object Module | Sort-Object Count -Descending |
        ForEach-Object { '{0} x {1}' -f $_.Count, $_.Name }) -join ', '
)
foreach ($t in $threads.Values) { [void][HootkeyIdle.Native]::CloseHandle($t.H) }
if ($Out) { $result | Set-Content $Out }
$result
