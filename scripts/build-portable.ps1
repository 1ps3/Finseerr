#Requires -Version 7.0
[CmdletBinding()]
param([switch]$Fetch)
$ErrorActionPreference='Stop'
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') { throw 'Windows x64 required.' }
$root=Split-Path -Parent $PSScriptRoot
$target=Join-Path $root 'target'
$build=Join-Path $target 'portable-build'
$bundle=Join-Path $target 'portable-input'
$dest=Join-Path $target 'portable'
New-Item -ItemType Directory -Path $bundle,$dest -Force | Out-Null
& (Join-Path $PSScriptRoot 'stage-player.ps1') -Profile release
& (Join-Path $PSScriptRoot 'stage-trailers.ps1') -Profile release -Fetch:$Fetch
foreach ($file in 'libmpv-2.dll','LICENSE.LGPL','yt-dlp.exe','deno.exe','YT-DLP-LICENSE.txt','DENO-LICENSE.txt') {
    Copy-Item -LiteralPath (Join-Path $target "release/$file") -Destination $bundle -Force
}
Copy-Item -LiteralPath (Join-Path $root 'artwork/phosphor/LICENSE.txt') -Destination (Join-Path $bundle 'PHOSPHOR-LICENSE.txt') -Force
Copy-Item -LiteralPath (Join-Path $root 'kit/assets/fonts/OFL.txt') -Destination (Join-Path $bundle 'OFL.txt') -Force
$prev=$env:FINSEERR_BUNDLE
$old=$env:CARGO_BUILD_BUILD_DIR
try {
    $env:FINSEERR_BUNDLE=$bundle
    $env:CARGO_BUILD_BUILD_DIR=$target
    & cargo build --manifest-path (Join-Path $root 'app/Cargo.toml') --target-dir $build --offline --locked --release --bin finseerr
    if ($LASTEXITCODE) {throw 'Portable build failed.'}
    $exe=Join-Path $build 'release/finseerr.exe'
    $info=[Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
    if ($info.InternalName -cne 'com.1ps3.finseerr' -or $info.ProductName -cne 'FinSeerr') {throw 'Unexpected Windows identity.'}
    Copy-Item -LiteralPath $exe -Destination (Join-Path $dest 'FinSeerr.exe') -Force
    Get-FileHash (Join-Path $dest 'FinSeerr.exe')
} finally {
    $env:FINSEERR_BUNDLE=$prev
    $env:CARGO_BUILD_BUILD_DIR=$old
}
