#Requires -Version 7.0
[CmdletBinding()]
param([ValidateSet('debug','release')][string]$Profile='debug', [switch]$Fetch)
$ErrorActionPreference = 'Stop'
$target = Join-Path (Split-Path -Parent $PSScriptRoot) 'target'
$cache = Join-Path $target 'cinema-tools'
$dest = Join-Path $target $Profile
New-Item -ItemType Directory -Path $cache,$dest -Force | Out-Null

function Confirm-CinemaFile([string]$Name,[string]$Digest,[string]$Url) {
    $path = Join-Path $cache $Name
    if (!(Test-Path -LiteralPath $path)) {
        if (!$Fetch -or !$Url) { throw "Missing $Name. Run scripts/stage-trailers.ps1 -Fetch to populate the build cache." }
        Invoke-WebRequest -Uri $Url -OutFile $path
    }
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $Digest) {
        throw "Unexpected SHA256 for $Name in $cache."
    }
}
Confirm-CinemaFile yt-dlp.exe 4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6 'https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.exe'
Confirm-CinemaFile YT-DLP-LICENSE.txt 7E12E5DF4BAE12CB21581BA157CED20E1986A0508DD10D0E8A4AB9A4CF94E85C 'https://raw.githubusercontent.com/yt-dlp/yt-dlp/2026.12.12/LICENSE'
Confirm-CinemaFile DENO-LICENSE.txt F62497FFFECC0852960C8D3E6934B9DB86D16396E9B604072E923892CAE3A588 'https://raw.githubusercontent.com/denoland/deno/v2.9.9/LICENSE.md'
if (!(Test-Path -LiteralPath (Join-Path $cache 'deno.exe'))) {
    Confirm-CinemaFile deno.zip efdeb5d780faba02b4af2dddaaae6b360c188f97f0e43774df56e0240b7aeade 'https://github.com/denoland/deno/releases/download/v2.9.9/deno-x86_64-pc-windows-msvc.zip'
    Expand-Archive -LiteralPath (Join-Path $cache 'deno.zip') -DestinationPath $cache
}
Confirm-CinemaFile deno.exe 0C4AF03C7512CD49FB3133539A75D4DF13359EA4DC60FBF0029C8303EC061B88
foreach ($file in 'yt-dlp.exe','deno.exe','YT-DLP-LICENSE.txt','DENO-LICENSE.txt') {
    Copy-Item -LiteralPath (Join-Path $cache $file) -Destination $dest -Force
}
