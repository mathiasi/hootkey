# SPDX-License-Identifier: GPL-3.0-or-later
# Fetches what gaze's face models need at run time (docs/MODELS.md, D-066):
# ONNX Runtime's DLL and the model files. `cargo build` never fetches them.
#
#   scripts/fetch-models.ps1           fetch what's missing or wrong
#   scripts/fetch-models.ps1 -Check    check the placed files; download nothing
#   scripts/fetch-models.ps1 -Dest D:\elsewhere
#
# The files land in models\ at the repository's root, which git ignores.
# Each download goes to a new, empty folder of its own and is treated as
# untrusted: nothing in it runs, and nothing is taken from it until its size
# and SHA-256 match the ones below. A zip gives only the entries named below,
# and each of those is checked against its own SHA-256 before it's placed.

#Requires -Version 7.0

param(
    [string]$Dest = "",
    [switch]$Check
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
Add-Type -AssemblyName System.IO.Compression.FileSystem

if (-not $Dest) { $Dest = Join-Path (Split-Path -Parent $PSScriptRoot) "models" }
# Against PowerShell's location, not the process's: .NET's calls below would
# take a relative path from the process's directory.
$Dest = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Dest)

# Each download: where it comes from, its size and SHA-256, and the files it
# gives, by their place under -Dest. `Entry` is the file's name in a zip.
$downloads = @(
    @{
        # The release page publishes this SHA-256 as the asset's digest.
        Name   = "onnxruntime-win-x64-1.31.1.zip"
        Url    = "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-1.31.1.zip"
        Bytes  = 82929944
        Sha256 = "5869e26bb25314375f2d5ef1877e3ea06b1543d6c710e6e4a1ec2f7177ab4b2c"
        Files  = @(
            @{ To = "onnxruntime\onnxruntime.dll"; Entry = "onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll"; Sha256 = "cb2fa518b18356617f6f9f460c012501da2819ec7e5c1d80bd8f5de20492db0c" }
            @{ To = "onnxruntime\LICENSE"; Entry = "onnxruntime-win-x64-1.31.1/LICENSE"; Sha256 = "c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674" }
            @{ To = "onnxruntime\ThirdPartyNotices.txt"; Entry = "onnxruntime-win-x64-1.31.1/ThirdPartyNotices.txt"; Sha256 = "c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622" }
        )
    }
    @{
        # Pinned to the commit that added it, not `main`.
        Name   = "face_detection_yunet_2026may.onnx"
        Url    = "https://media.githubusercontent.com/media/opencv/opencv_zoo/26cc381e4d2594bb9f47a26eb8fd96c94a13660d/models/face_detection_yunet/face_detection_yunet_2026may.onnx"
        Bytes  = 229738
        Sha256 = "ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0"
        Files  = @(
            @{ To = "face_detection_yunet_2026may.onnx"; Sha256 = "ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0" }
        )
    }
    @{
        # The .onnx reads its weights from the .data beside it.
        Name   = "facemap_3dmm-onnx-float.zip"
        Url    = "https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/facemap_3dmm/releases/v0.68.0/facemap_3dmm-onnx-float.zip"
        Bytes  = 20195350
        Sha256 = "d58aa155b92d651ac2ce9806ec7eab65102acd345e7c073c3721890684a171f0"
        Files  = @(
            @{ To = "facemap_3dmm.onnx"; Entry = "facemap_3dmm-onnx-float/facemap_3dmm_onnx/facemap_3dmm.onnx"; Sha256 = "5800319da096e90886a5aaa968e0d0040a12b1f3bdcb1d3dbd0918ec2c4dbf1e" }
            @{ To = "facemap_3dmm.data"; Entry = "facemap_3dmm-onnx-float/facemap_3dmm_onnx/facemap_3dmm.data"; Sha256 = "d91a7580ef8fa19e97f470f198fe12bcf69d062900b3d7020f2e638b87633006" }
        )
    }
    @{
        Name   = "meanFace.npy"
        Url    = "https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/facemap_3dmm/v1/meanFace.npy"
        Bytes  = 944
        Sha256 = "e3208f297372c80878910f1bfb2df703efdc6b2beb437d6ad3cbccf864e1976b"
        Files  = @(
            @{ To = "meanFace.npy"; Sha256 = "e3208f297372c80878910f1bfb2df703efdc6b2beb437d6ad3cbccf864e1976b" }
        )
    }
    @{
        Name   = "shapeBasis.npy"
        Url    = "https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/facemap_3dmm/v1/shapeBasis.npy"
        Bytes  = 178832
        Sha256 = "8c037c5615b83369531bc6f6f94d0f7f1b46b36ad41b73002542f9c1be970544"
        Files  = @(
            @{ To = "shapeBasis.npy"; Sha256 = "8c037c5615b83369531bc6f6f94d0f7f1b46b36ad41b73002542f9c1be970544" }
        )
    }
    @{
        Name   = "blendShape.npy"
        Url    = "https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/facemap_3dmm/v1/blendShape.npy"
        Bytes  = 31952
        Sha256 = "15476b06029b948048b1b9aa5273983036e5f185ab1667fd68193d4ebe9b829a"
        Files  = @(
            @{ To = "blendShape.npy"; Sha256 = "15476b06029b948048b1b9aa5273983036e5f185ab1667fd68193d4ebe9b829a" }
        )
    }
)

function Get-Sha256([string]$Path) {
    (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

# True if the file is there and its SHA-256 is the one given.
function Test-Placed([string]$Path, [string]$Sha256) {
    (Test-Path -LiteralPath $Path -PathType Leaf) -and ((Get-Sha256 $Path) -eq $Sha256)
}

$work = $null
$bad = 0
try {
    foreach ($d in $downloads) {
        $missing = @($d.Files | Where-Object { -not (Test-Placed (Join-Path $Dest $_.To) $_.Sha256) })
        foreach ($f in $d.Files) {
            $state = if ($missing -contains $f) { "missing or wrong" } else { "ok" }
            Write-Host ("{0,-17} {1}" -f $state, (Join-Path $Dest $f.To))
        }
        if ($missing.Count -eq 0) { continue }
        if ($Check) { $bad += $missing.Count; continue }
        # A folder where a file goes would take the file inside it.
        foreach ($f in $missing) {
            foreach ($p in (Join-Path $Dest $f.To), "$(Join-Path $Dest $f.To).part") {
                if (Test-Path -LiteralPath $p -PathType Container) { throw "$p is a folder; remove it and run again" }
            }
        }

        # A new, empty folder for this download alone.
        if (-not $work) {
            $work = Join-Path ([IO.Path]::GetTempPath()) "hootkey-fetch-$([guid]::NewGuid().ToString('N'))"
        }
        $stage = Join-Path $work ($d.Name -replace '\W', '_')
        New-Item -ItemType Directory -Path $stage | Out-Null
        $file = Join-Path $stage $d.Name

        Write-Host "downloading       $($d.Url)"
        # Tried again after an HTTP error, as a server can be busy for a moment.
        Invoke-WebRequest -Uri $d.Url -OutFile $file -MaximumRedirection 5 -MaximumRetryCount 3 -RetryIntervalSec 10
        $bytes = (Get-Item -LiteralPath $file).Length
        if ($bytes -ne $d.Bytes) { throw "$($d.Name): $bytes bytes, expected $($d.Bytes)" }
        $sum = Get-Sha256 $file
        if ($sum -ne $d.Sha256) { throw "$($d.Name): SHA-256 $sum, expected $($d.Sha256)" }
        Write-Host "checked           $($d.Name): $bytes bytes, SHA-256 matches"

        $zip = if ($d.Name.EndsWith(".zip")) { [IO.Compression.ZipFile]::OpenRead($file) } else { $null }
        try {
            foreach ($f in $missing) {
                $to = Join-Path $Dest $f.To
                New-Item -ItemType Directory -Force -Path (Split-Path -Parent $to) | Out-Null
                $part = "$to.part"
                if ($zip) {
                    $entry = $zip.GetEntry($f.Entry)
                    if (-not $entry) { throw "$($d.Name) has no $($f.Entry)" }
                    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $part, $true)
                } else {
                    Copy-Item -LiteralPath $file -Destination $part -Force
                }
                $sum = Get-Sha256 $part
                if ($sum -ne $f.Sha256) {
                    Remove-Item -LiteralPath $part -Force
                    throw "$($f.To): SHA-256 $sum, expected $($f.Sha256)"
                }
                Move-Item -LiteralPath $part -Destination $to -Force
                if (-not (Test-Placed $to $f.Sha256)) { throw "$($f.To): not in place after the move" }
                Write-Host "placed            $to"
            }
        } finally {
            if ($zip) { $zip.Dispose() }
        }
    }
} finally {
    if ($work) { Remove-Item -Recurse -Force -LiteralPath $work -ErrorAction SilentlyContinue }
}

$count = ($downloads | ForEach-Object { $_.Files.Count } | Measure-Object -Sum).Sum
if ($bad) {
    Write-Host "$bad of $count files are missing or don't match their SHA-256 in $Dest."
    exit 1
}
Write-Host "All $count files in $Dest match their SHA-256."
