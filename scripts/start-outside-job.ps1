# Starts a program outside the job objects of the shell that runs this, so
# that it outlives whatever started that shell. Use it to start a Hootkey
# that should keep running, such as an everyday build:
#
#   .\scripts\start-outside-job.ps1 -FilePath <exe> [-ArgumentList <args>]
#       [-WorkingDirectory <dir>]
#
# Why: a shell in the Claude app runs inside a job that ends every process
# in it when the app quits, as the app does to install an update. What the
# shell starts with Start-Process joins that job too. On 2026-12-02 an
# update ended a Hootkey started that way, and Docker Desktop with it. A
# process ended with its job gets no chance to log anything, and Windows
# records nothing either.
#
# It creates the process with CREATE_BREAKAWAY_FROM_JOB, and without this
# shell's console, so that closing that doesn't end a console program (a
# debug build) either. It prints the new process's ID, and checks that the new process isn't in this shell's job. It may
# still be in a job further out: on Windows 11, apps started from Explorer
# are too. If a job doesn't allow breaking away, it stops with an error and
# starts nothing.
param(
    [Parameter(Mandatory)] [string]$FilePath,
    [string[]]$ArgumentList = @(),
    [string]$WorkingDirectory
)
$ErrorActionPreference = 'Stop'

Add-Type -Namespace HootkeyStart -Name Native -MemberDefinition @'
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
public struct STARTUPINFO {
    public int cb; public string reserved; public string desktop; public string title;
    public int x, y, width, height, xChars, yChars, fill, flags;
    public short showWindow, reserved2; public IntPtr reserved3, stdIn, stdOut, stdErr;
}
[StructLayout(LayoutKind.Sequential)]
public struct PROCESS_INFORMATION { public IntPtr process, thread; public uint processId, threadId; }
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CreateProcessW(string app, System.Text.StringBuilder commandLine,
    IntPtr processAttributes, IntPtr threadAttributes, bool inheritHandles, uint flags,
    IntPtr environment, string directory, ref STARTUPINFO startup, out PROCESS_INFORMATION info);
[DllImport("kernel32.dll")] public static extern bool IsProcessInJob(IntPtr process, IntPtr job, out bool result);
[DllImport("kernel32.dll")] public static extern IntPtr GetCurrentProcess();
[DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
[DllImport("kernel32.dll")]
static extern bool QueryInformationJobObject(IntPtr job, int infoClass, IntPtr info, int length, IntPtr returned);

// The process IDs in this process's own job (with a null handle, Windows
// asks that one).
public static List<long> InMyJob() {
    const int Max = 4096;
    IntPtr buffer = Marshal.AllocHGlobal(8 + 8 * Max);
    try {
        Marshal.WriteInt32(buffer, 0, Max);
        var ids = new List<long>();
        if (!QueryInformationJobObject(IntPtr.Zero, 3, buffer, 8 + 8 * Max, IntPtr.Zero)) return ids;
        int count = Marshal.ReadInt32(buffer, 4);
        for (int i = 0; i < count; i++) ids.Add(Marshal.ReadIntPtr(buffer, 8 + 8 * i).ToInt64());
        return ids;
    } finally {
        Marshal.FreeHGlobal(buffer);
    }
}
'@ -UsingNamespace System.Collections.Generic

# One argument as CommandLineToArgvW reads it back.
function Quote([string]$arg) {
    if ($arg -and $arg -notmatch '[\s"]') { return $arg }
    $escaped = [regex]::Replace($arg, '(\\*)"', { param($m) $m.Groups[1].Value * 2 + '\"' })
    '"' + [regex]::Replace($escaped, '(\\+)$', { param($m) $m.Groups[1].Value * 2 }) + '"'
}

$exe = (Resolve-Path $FilePath).Path
$dir = if ($WorkingDirectory) { (Resolve-Path $WorkingDirectory).Path } else { Split-Path $exe }
$line = ((@($exe) + $ArgumentList) | ForEach-Object { Quote $_ }) -join ' '

$CREATE_BREAKAWAY_FROM_JOB = 0x01000000
$DETACHED_PROCESS = 0x00000008
$startup = New-Object HootkeyStart.Native+STARTUPINFO
$startup.cb = [Runtime.InteropServices.Marshal]::SizeOf($startup)
$info = New-Object HootkeyStart.Native+PROCESS_INFORMATION
$ok = [HootkeyStart.Native]::CreateProcessW($exe, [Text.StringBuilder]::new($line), [IntPtr]::Zero,
    [IntPtr]::Zero, $false, $CREATE_BREAKAWAY_FROM_JOB -bor $DETACHED_PROCESS, [IntPtr]::Zero, $dir,
    [ref]$startup, [ref]$info)
if (-not $ok) {
    $err = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
    if ($err -eq 5) { throw "A job this shell is in doesn't allow breaking away; $exe was not started." }
    throw "CreateProcess failed with error $err; $exe was not started."
}
try {
    $shellInJob = $false
    [void][HootkeyStart.Native]::IsProcessInJob([HootkeyStart.Native]::GetCurrentProcess(), [IntPtr]::Zero,
        [ref]$shellInJob)
    if (-not $shellInJob) {
        "Started process $($info.processId). This shell is in no job, so there was none to leave."
    }
    elseif ([HootkeyStart.Native]::InMyJob() -contains [long]$info.processId) {
        Write-Warning "Process $($info.processId) started, but it is still in this shell's job."
    }
    else { "Started process $($info.processId), outside this shell's job." }
}
finally {
    [void][HootkeyStart.Native]::CloseHandle($info.thread)
    [void][HootkeyStart.Native]::CloseHandle($info.process)
}
