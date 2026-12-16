[CmdletBinding()]
param([ValidateSet('debug','release')][string]$Profile = 'debug')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cache = Join-Path $root 'target'
$destination = Join-Path $cache $Profile
New-Item -ItemType Directory -Path $destination -Force | Out-Null
$archive = Join-Path $cache 'libmpv-v0.42.0-x86_64-w64-mingw32-lgpl.zip'
if (!(Test-Path -LiteralPath $archive)) {
    Invoke-WebRequest -Uri 'https://github.com/mpv-player/mpv/releases/download/v0.42.0/libmpv-v0.42.0-x86_64-w64-mingw32-lgpl.zip' -OutFile $archive
}
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne '8e5f77430efc53ef175804ba6618527e3af0448a0dcabf04d3cc72659d1a6fce') {
    throw 'Unexpected libmpv archive digest. Check the cached archive under target.'
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($archive)
try {
    foreach ($entry in $zip.Entries) {
        if ($entry.Name -in @('libmpv-2.dll','LICENSE.LGPL')) {
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry,(Join-Path $destination $entry.Name),$true)
        }
    }
} finally { $zip.Dispose() }
Get-Item -LiteralPath (Join-Path $destination 'libmpv-2.dll')
