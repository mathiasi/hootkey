# SPDX-License-Identifier: GPL-3.0-or-later
# Renders hootkey-bench's fixture pages in headless Chrome, light and dark,
# at 100% and 150%, and writes their PNGs and annotations.json into
# crates/hootkey-bench/fixtures/. Our own pages only: no other app is on
# them, and headless Chrome opens no window and sends no input.
#
#   scripts/fixtures.ps1 [-Chrome path\to\chrome.exe] [-Bench out\windows\hootkey-bench.exe]
#
# The golden files change with the images: run `cargo test -p hootkey-bench`
# with HOOTKEY_UPDATE_GOLDEN=1 afterwards, and look at the diff.

param(
    [string]$Chrome = "",
    [string]$Bench = "out\windows\hootkey-bench.exe"
)
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$pages = Join-Path $root "crates\hootkey-bench\fixtures\pages"
$out = Join-Path $root "crates\hootkey-bench\fixtures"
if (-not $Chrome) {
    $Chrome = @(
        "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
        "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
        "$env:LOCALAPPDATA\Google\Chrome\Application\chrome.exe"
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $Chrome) { throw "Chrome not found; pass -Chrome" }
}
$bench = if ([IO.Path]::IsPathRooted($Bench)) { $Bench } else { Join-Path $root $Bench }

$work = Join-Path ([IO.Path]::GetTempPath()) "hootkey-fixtures"
$raw = Join-Path $work "raw"
$userData = Join-Path $work "profile"
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $raw | Out-Null

function Invoke-Chrome([string[]]$ChromeArgs, [string]$StdOut) {
    $common = @(
        "--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run",
        "--no-default-browser-check", "--disable-extensions", "--mute-audio",
        "--user-data-dir=`"$userData`"", "--window-size=1280,800", "--virtual-time-budget=2000"
    )
    $p = @{
        FilePath = $Chrome
        ArgumentList = $common + $ChromeArgs
        Wait = $true
        NoNewWindow = $true
        PassThru = $true
        RedirectStandardError = (Join-Path $work "chrome-err.txt")
    }
    if ($StdOut) { $p.RedirectStandardOutput = $StdOut }
    $proc = Start-Process @p
    if ($proc.ExitCode -ne 0) { throw "chrome exited with $($proc.ExitCode)" }
}

$base = "file:///" + ($pages -replace '\\', '/')
foreach ($page in "elements", "canvas") {
    foreach ($theme in "light", "dark") {
        foreach ($dpr in 1, 1.5) {
            $name = "$page-$theme-$([int]($dpr * 100))"
            $url = "$base/$page.html?theme=$theme"
            $scale = "--force-device-scale-factor=$dpr"
            Invoke-Chrome @($scale, "--screenshot=`"$out\$name.png`"", $url) ""
            $dom = Join-Path $work "$name.html"
            Invoke-Chrome @($scale, "--dump-dom", $url) $dom
            $text = Get-Content -Raw $dom
            $m = [regex]::Match($text, '<script type="application/json" id="truth">(.*?)</script>', "Singleline")
            if (-not $m.Success) { throw "$name`: no truth in the page" }
            Set-Content -NoNewline -Encoding utf8NoBOM (Join-Path $raw "$name.json") $m.Groups[1].Value
            Write-Host "$name done"
        }
    }
}

& $bench fixtures $raw $out
if ($LASTEXITCODE -ne 0) { throw "hootkey-bench fixtures failed" }
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
