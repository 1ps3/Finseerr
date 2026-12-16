#Requires -Version 7.0
# Cargo generates the Windows icon from the same SVG as the in-app mark.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'This preview packages Windows x64.'
}
$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root 'target'
$manifest = Join-Path $root 'app/Cargo.toml'
& cargo build --manifest-path $manifest --target-dir $target --offline --locked --release --bin finseerr
if ($LASTEXITCODE) { throw 'FinSeerr build failed.' }
$info = [Diagnostics.FileVersionInfo]::GetVersionInfo((Join-Path $target 'release/finseerr.exe'))
if ($info.InternalName -cne 'com.1ps3.finseerr' -or $info.ProductName -cne 'FinSeerr') {
    throw 'Check Windows identity resources.'
}
& (Join-Path $PSScriptRoot 'stage-player.ps1') -Profile release
if (Test-Path -LiteralPath (Join-Path $target 'cinema-tools/yt-dlp.exe')) {
    & (Join-Path $PSScriptRoot 'stage-trailers.ps1') -Profile release
}
Copy-Item -LiteralPath (Join-Path $root 'artwork/phosphor/LICENSE.txt') -Destination (Join-Path $target 'release/PHOSPHOR-LICENSE.txt') -Force
Copy-Item -LiteralPath (Join-Path $root 'kit/assets/fonts/OFL.txt') -Destination (Join-Path $target 'release/OFL.txt') -Force
Get-Item -LiteralPath $info.FileName
