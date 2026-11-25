# A measured Hootkey run that needs nobody at the keyboard, for the latency
# numbers in docs/plans/M1.md. Run it from PowerShell on the Windows host, with
# the machine unlocked, after `scripts/win-build.sh --release`:
#
#   .\scripts\measure-run.ps1 [-PerWindow 20]
#
# It starts `hootkey --measure`, then presses Caps Lock in pairs: one shows
# the hints, the next cancels them, so nothing is ever clicked. If a press
# were ever missed, Caps Lock toggles twice and ends where it was. It does
# -PerWindow invokes with the window in front, then with a new File
# Explorer window on C:\Windows, then with an InPrivate Edge window on a
# long Wikipedia list. Then it quits Hootkey, closes that Explorer window,
# and prints `hootkey report` for this run. The InPrivate window stays.
#
# Keep off the keyboard and mouse while it runs: about 3 minutes at 20.
param([int]$PerWindow = 20)
$ErrorActionPreference = 'Stop'

$repo = Split-Path $PSScriptRoot -Parent
$exe = Join-Path $repo 'out\windows\hootkey.exe'
$invokes = Join-Path $env:LOCALAPPDATA 'Hootkey\logs\invokes.jsonl'
if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'The machine is locked.' }
if (Get-Process hootkey -ErrorAction SilentlyContinue) { throw 'Hootkey is running; quit it first (hootkey quit).' }
if (-not (Test-Path $exe)) { throw "No $exe; build it first." }

Add-Type -Namespace HootkeyMeasure -Name Keys -MemberDefinition @'
[DllImport("user32.dll")]
public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
'@

function Press-CapsLock {
    [HootkeyMeasure.Keys]::keybd_event(0x14, 0x3A, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 30
    [HootkeyMeasure.Keys]::keybd_event(0x14, 0x3A, 2, [UIntPtr]::Zero)
}

function Invoke-Round([string]$what) {
    for ($i = 0; $i -lt $PerWindow; $i++) {
        Press-CapsLock                      # hints up
        Start-Sleep -Milliseconds 400
        Press-CapsLock                      # the hotkey again cancels
        Start-Sleep -Milliseconds (Get-Random -Minimum 500 -Maximum 1000)
    }
    '{0}: {1} invokes' -f $what, $PerWindow
}

$before = if (Test-Path $invokes) { @(Get-Content $invokes).Count } else { 0 }
$capsBefore = [console]::CapsLock
Start-Process -FilePath $exe -ArgumentList '--measure' -WorkingDirectory $repo
Start-Sleep -Seconds 4

Invoke-Round 'window in front'

Start-Process -FilePath explorer.exe -ArgumentList 'C:\Windows'
Start-Sleep -Seconds 4
Invoke-Round 'File Explorer'

Start-Process -FilePath msedge -ArgumentList '--inprivate', 'https://en.wikipedia.org/wiki/List_of_programming_languages'
Start-Sleep -Seconds 8
Invoke-Round 'Edge InPrivate'

& $exe quit
Start-Sleep -Seconds 2
(New-Object -ComObject Shell.Application).Windows() |
    Where-Object { $_.LocationURL -eq 'file:///C:/Windows' } |
    ForEach-Object { $_.Quit() }
if ([console]::CapsLock -ne $capsBefore) { Write-Warning 'Caps Lock changed: a press was missed.' }

$run = Join-Path $env:TEMP 'hootkey-measure-run.jsonl'
Get-Content $invokes | Select-Object -Skip $before | Set-Content $run
& $exe report $run | Out-String
Remove-Item $run
