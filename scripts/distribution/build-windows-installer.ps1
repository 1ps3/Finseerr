#Requires -Version 7.0
<#
.SYNOPSIS
    Builds and signs private Windows x64 distribution artifacts (portable EXE + Inno Setup installer) for FinSeerr.

.DESCRIPTION
    Reuses scripts/build-portable.ps1, the permanent Windows identity (com.1ps3.finseerr / FinSeerr),
    and the vector-rendered FinSeerr icon resource. Produces both a signed portable executable and a
    signed per-user Inno Setup installer (with a signed embedded uninstaller) under target/distribution/windows/,
    then writes SHA256SUMS.txt over the final signed outputs.

    Offline by default (except RFC 3161 timestamping when -TimestampUrl is provided, or -Fetch if explicitly
    requested to populate cached third-party trailer helpers). Performs no uploads and makes no changes to
    Windows certificate stores.
#>
[CmdletBinding()]
param(
    [string]$CertThumbprint,
    [string]$CertSubjectName,
    [ValidateSet('CurrentUser', 'LocalMachine')]
    [string]$CertStoreLocation = 'CurrentUser',
    [string]$CertStoreName = 'My',
    [string]$CustomSignScript,
    [string]$TimestampUrl,
    [switch]$NoTimestamp,
    [switch]$AllowUntrustedRoot,
    [switch]$Unsigned,

    [string]$PortableExe,
    [switch]$Fetch,
    [string]$Publisher = 'FinSeerr',
    [string]$IsccPath,
    [string]$SignToolPath,
    [string]$OutputDir,
    [switch]$SkipInstaller
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not $IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'scripts/distribution/build-windows-installer.ps1 requires Windows x64.'
}

$repoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$targetRoot = Join-Path $repoRoot 'target'
$cargoTomlPath = Join-Path $repoRoot 'app\Cargo.toml'
$rcPath = Join-Path $repoRoot 'scripts\FinSeerr.rc'
$portableBuilder = Join-Path $repoRoot 'scripts\build-portable.ps1'
$issPath = Join-Path $PSScriptRoot 'FinSeerr.iss'
$signScript = Join-Path $PSScriptRoot 'sign-windows.ps1'

function Get-CargoPackageVersion([string]$ManifestPath) {
    $inPackage = $false
    foreach ($line in Get-Content -LiteralPath $ManifestPath) {
        if ($line -match '^\s*\[([^\]]+)\]\s*$') {
            $inPackage = ($Matches[1].Trim() -eq 'package')
            continue
        }
        if ($inPackage -and $line -match '^\s*version\s*=\s*"([^"]+)"') {
            $ver = $Matches[1].Trim()
            if ($ver -notmatch '^\d+\.\d+\.\d+$') {
                throw "Expected canonical major.minor.patch version in app/Cargo.toml, found '$ver'."
            }
            return $ver
        }
    }
    throw "Could not parse [package].version from $ManifestPath."
}

function Assert-RcMatchesVersion([string]$ResourcePath, [string]$ExpectedVersion) {
    $raw = Get-Content -Raw -LiteralPath $ResourcePath
    $commaVer = ($ExpectedVersion -replace '\.', ',') + ',0'
    $checks = @(
        @{ Label = 'FILEVERSION'; Pattern = "(?m)^\s*FILEVERSION\s+$([regex]::Escape($commaVer))\s*$" },
        @{ Label = 'PRODUCTVERSION'; Pattern = "(?m)^\s*PRODUCTVERSION\s+$([regex]::Escape($commaVer))\s*$" },
        @{ Label = 'FileVersion'; Pattern = "VALUE\s+""FileVersion"",\s+""$([regex]::Escape($ExpectedVersion))""" },
        @{ Label = 'ProductVersion'; Pattern = "VALUE\s+""ProductVersion"",\s+""$([regex]::Escape($ExpectedVersion))""" },
        @{ Label = 'InternalName'; Pattern = 'VALUE\s+"InternalName",\s+"com\.1ps3\.finseerr"' },
        @{ Label = 'ProductName'; Pattern = 'VALUE\s+"ProductName",\s+"FinSeerr"' }
    )
    foreach ($check in $checks) {
        if ($raw -notmatch $check.Pattern) {
            throw "scripts/FinSeerr.rc mismatch for $($check.Label). Keep scripts/FinSeerr.rc aligned with app/Cargo.toml ($ExpectedVersion) and identity com.1ps3.finseerr."
        }
    }
}

function Resolve-Iscc([string]$ExplicitPath) {
    if ($ExplicitPath) {
        $resolved = [IO.Path]::GetFullPath($ExplicitPath, $PWD.Path)
        if (-not (Test-Path -LiteralPath $resolved -PathType Leaf)) {
            throw "Specified ISCC.exe not found: $resolved"
        }
        return $resolved
    }

    $cmd = Get-Command iscc.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    )
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            return $candidate
        }
    }

    throw 'Inno Setup 6 compiler (ISCC.exe) not found. Install Inno Setup 6, pass -IsccPath, or pass -SkipInstaller to build only the portable executable.'
}

function Assert-FinSeerrPortablePe([string]$ExePath, [string]$ExpectedVersion, [switch]$RequireUnsigned) {
    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        throw "Portable executable not found: $ExePath"
    }
    if ([IO.File]::GetAttributes($ExePath).HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw "Refusing to package a reparse point or symlink: $ExePath"
    }

    $stream = [IO.File]::OpenRead($ExePath)
    try {
        $pe = [System.Reflection.PortableExecutable.PEReader]::new($stream)
        try {
            $headers = $pe.PEHeaders
            if ($headers.CoffHeader.Machine -ne 'Amd64' -or $headers.IsDll) {
                throw "Expected a Windows x64 executable: $ExePath"
            }
            if ($RequireUnsigned -and $headers.PEHeader.CertificateTableDirectory.Size -ne 0) {
                throw "Expected an unsigned input executable before signing: $ExePath"
            }
        } finally {
            $pe.Dispose()
        }
    } finally {
        $stream.Dispose()
    }

    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($ExePath)
    if ($info.InternalName -cne 'com.1ps3.finseerr' -or
        $info.ProductName -cne 'FinSeerr' -or
        $info.FileVersion -cne $ExpectedVersion -or
        $info.ProductVersion -cne $ExpectedVersion) {
        throw "Unexpected Windows version/identity metadata in ${ExePath}: ProductName='$($info.ProductName)', InternalName='$($info.InternalName)', FileVersion='$($info.FileVersion)', ProductVersion='$($info.ProductVersion)'."
    }
}

function Export-IconFromPe([string]$ExePath, [string]$DestinationIco) {
    if (-not ('FinSeerrPeIconExtractor' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;

public static class FinSeerrPeIconExtractor
{
    private const uint LOAD_LIBRARY_AS_DATAFILE = 0x00000002;
    private const uint LOAD_LIBRARY_AS_IMAGE_RESOURCE = 0x00000020;
    private static readonly IntPtr RT_ICON = (IntPtr)3;
    private static readonly IntPtr RT_GROUP_ICON = (IntPtr)14;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr LoadLibraryExW(string lpLibFileName, IntPtr hFile, uint dwFlags);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool FreeLibrary(IntPtr hModule);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr FindResourceW(IntPtr hModule, IntPtr lpName, IntPtr lpType);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LoadResource(IntPtr hModule, IntPtr hResInfo);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LockResource(IntPtr hResData);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern uint SizeofResource(IntPtr hModule, IntPtr hResInfo);

    private static byte[] ReadResource(IntPtr module, IntPtr name, IntPtr type)
    {
        IntPtr info = FindResourceW(module, name, type);
        if (info == IntPtr.Zero)
            throw new Win32Exception(Marshal.GetLastWin32Error(), "Icon resource not found in PE.");
        uint size = SizeofResource(module, info);
        IntPtr loaded = LoadResource(module, info);
        if (loaded == IntPtr.Zero || size == 0)
            throw new Win32Exception(Marshal.GetLastWin32Error(), "Failed to load icon resource from PE.");
        IntPtr ptr = LockResource(loaded);
        if (ptr == IntPtr.Zero)
            throw new InvalidOperationException("Failed to lock icon resource.");
        byte[] bytes = new byte[size];
        Marshal.Copy(ptr, bytes, 0, (int)size);
        return bytes;
    }

    public static void ExtractResourceOne(string exePath, string icoPath)
    {
        IntPtr module = LoadLibraryExW(exePath, IntPtr.Zero, LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE);
        if (module == IntPtr.Zero)
            throw new Win32Exception(Marshal.GetLastWin32Error(), "Failed to open PE as data file.");
        try
        {
            byte[] grp = ReadResource(module, (IntPtr)1, RT_GROUP_ICON);
            if (grp.Length < 6)
                throw new InvalidDataException("Invalid RT_GROUP_ICON header.");
            ushort reserved = BitConverter.ToUInt16(grp, 0);
            ushort type = BitConverter.ToUInt16(grp, 2);
            ushort count = BitConverter.ToUInt16(grp, 4);
            if (reserved != 0 || type != 1 || count == 0 || grp.Length < 6 + count * 14)
                throw new InvalidDataException("Malformed RT_GROUP_ICON directory.");

            var images = new List<byte[]>(count);
            using var ms = new MemoryStream();
            using var bw = new BinaryWriter(ms);
            bw.Write(reserved);
            bw.Write(type);
            bw.Write(count);

            uint dataOffset = (uint)(6 + count * 16);
            for (int i = 0; i < count; i++)
            {
                int entryOffset = 6 + i * 14;
                ushort iconId = BitConverter.ToUInt16(grp, entryOffset + 12);
                byte[] img = ReadResource(module, (IntPtr)iconId, RT_ICON);
                images.Add(img);

                bw.Write(grp, entryOffset, 8);
                bw.Write((uint)img.Length);
                bw.Write(dataOffset);
                dataOffset += (uint)img.Length;
            }
            foreach (byte[] img in images)
            {
                bw.Write(img);
            }
            File.WriteAllBytes(icoPath, ms.ToArray());
        }
        finally
        {
            FreeLibrary(module);
        }
    }
}
'@
    }
    [FinSeerrPeIconExtractor]::ExtractResourceOne($ExePath, $DestinationIco)
}

function Resolve-SetupIcon([string]$StagedExe, [string]$StagingDir) {
    $destIco = Join-Path $StagingDir 'FinSeerr.ico'
    $searchDirs = @(
        (Join-Path $targetRoot 'portable-build\release\build'),
        (Join-Path $targetRoot 'release\build')
    )
    $found = foreach ($dir in $searchDirs) {
        if (Test-Path -LiteralPath $dir -PathType Container) {
            Get-ChildItem -LiteralPath $dir -Directory -Filter 'finseerr-*' | ForEach-Object {
                $candidate = Join-Path $_.FullName 'out\FinSeerr.ico'
                if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                    Get-Item -LiteralPath $candidate
                }
            }
        }
    }
    $latest = $found | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
    if ($latest) {
        Copy-Item -LiteralPath $latest.FullName -Destination $destIco -Force
        return $destIco
    }

    Export-IconFromPe -ExePath $StagedExe -DestinationIco $destIco
    return $destIco
}

function Format-InnoSignToken([string]$Value) {
    return ($Value -replace '\$', '$$')
}

# Validate signing vs unsigned mode before doing any work.
$signingFlags = @(@(
    [bool]$CertThumbprint,
    [bool]$CertSubjectName,
    [bool]$CustomSignScript
) | Where-Object { $_ })

if ($Unsigned) {
    if ($signingFlags.Count -gt 0 -or $TimestampUrl -or $NoTimestamp -or $AllowUntrustedRoot) {
        throw 'Do not combine -Unsigned with signing or timestamping parameters.'
    }
} else {
    if ($signingFlags.Count -ne 1) {
        throw 'Specify exactly one signing method (-CertThumbprint, -CertSubjectName, or -CustomSignScript), or pass -Unsigned explicitly for an unsigned local test build.'
    }
    if (-not $NoTimestamp -and -not $TimestampUrl) {
        throw 'Supply -TimestampUrl <https://...> for signed builds, or pass -NoTimestamp explicitly for offline/non-release signing.'
    }
    if ($NoTimestamp -and $TimestampUrl) {
        throw 'Do not combine -TimestampUrl with -NoTimestamp.'
    }
}

$version = Get-CargoPackageVersion $cargoTomlPath
Assert-RcMatchesVersion -ResourcePath $rcPath -ExpectedVersion $version

$iscc = $null
if (-not $SkipInstaller) {
    $iscc = Resolve-Iscc $IsccPath
}

if ($PortableExe) {
    $sourceExe = [IO.Path]::GetFullPath($PortableExe, $PWD.Path)
    if ($Fetch) {
        Write-Warning '-Fetch is ignored because -PortableExe was supplied.'
    }
} else {
    Write-Host "Building portable FinSeerr $version via scripts/build-portable.ps1..."
    & $portableBuilder -Fetch:$Fetch
    if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {
        throw 'scripts/build-portable.ps1 failed.'
    }
    $sourceExe = Join-Path $targetRoot 'portable\FinSeerr.exe'
}

Assert-FinSeerrPortablePe -ExePath $sourceExe -ExpectedVersion $version -RequireUnsigned:(-not $Unsigned)

$suffix = if ($Unsigned) { '-unsigned' } else { '' }
$resolvedOutputDir = if ($OutputDir) {
    [IO.Path]::GetFullPath($OutputDir, $PWD.Path)
} else {
    Join-Path $targetRoot "distribution\windows\$version$suffix"
}
$runStage = Join-Path $targetRoot ("distribution\windows\stage-$version-" + [guid]::NewGuid().ToString('N'))
$licensesStage = Join-Path $runStage 'licenses'
$stagedExe = Join-Path $runStage 'FinSeerr.exe'

New-Item -ItemType Directory -Path $resolvedOutputDir, $licensesStage -Force | Out-Null

# Stage licenses from repo assets and portable input / release staging.
Copy-Item -LiteralPath (Join-Path $repoRoot 'artwork\phosphor\LICENSE.txt') -Destination (Join-Path $licensesStage 'PHOSPHOR-LICENSE.txt') -Force
Copy-Item -LiteralPath (Join-Path $repoRoot 'kit\assets\fonts\OFL.txt') -Destination (Join-Path $licensesStage 'OFL.txt') -Force

$thirdPartyNotices = @('LICENSE.LGPL', 'YT-DLP-LICENSE.txt', 'DENO-LICENSE.txt')
foreach ($notice in $thirdPartyNotices) {
    $noticePath = @(
        (Join-Path $targetRoot "portable-input\$notice"),
        (Join-Path $targetRoot "release\$notice"),
        (Join-Path $targetRoot "cinema-tools\$notice")
    ) | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1

    if ($noticePath) {
        Copy-Item -LiteralPath $noticePath -Destination (Join-Path $licensesStage $notice) -Force
    } elseif (-not $PortableExe) {
        throw "Expected third-party license notice '$notice' after running scripts/build-portable.ps1."
    } else {
        Write-Warning "Third-party notice '$notice' not found under target/. It remains embedded in FinSeerr.exe and unpacks to %LOCALAPPDATA%\com.1ps3.finseerr\runtime on first use."
    }
}

Copy-Item -LiteralPath $sourceExe -Destination $stagedExe -Force
$setupIcon = Resolve-SetupIcon -StagedExe $stagedExe -StagingDir $runStage

$signEnvNames = @(
    'FINSEERR_SIGN_CERT_THUMBPRINT',
    'FINSEERR_SIGN_CERT_SUBJECT',
    'FINSEERR_SIGN_CERT_STORE_LOCATION',
    'FINSEERR_SIGN_CERT_STORE_NAME',
    'FINSEERR_SIGN_CUSTOM_SCRIPT',
    'FINSEERR_SIGN_TIMESTAMP_URL',
    'FINSEERR_SIGN_NO_TIMESTAMP',
    'FINSEERR_SIGN_ALLOW_UNTRUSTED_ROOT',
    'FINSEERR_SIGN_SIGNTOOL_PATH',
    'FINSEERR_SIGN_DESCRIPTION'
)
$savedEnv = @{}
foreach ($name in $signEnvNames) {
    $savedEnv[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
}

try {
    if (-not $Unsigned) {
        $env:FINSEERR_SIGN_CERT_THUMBPRINT = $CertThumbprint
        $env:FINSEERR_SIGN_CERT_SUBJECT = $CertSubjectName
        $env:FINSEERR_SIGN_CERT_STORE_LOCATION = $CertStoreLocation
        $env:FINSEERR_SIGN_CERT_STORE_NAME = $CertStoreName
        $env:FINSEERR_SIGN_CUSTOM_SCRIPT = $CustomSignScript
        $env:FINSEERR_SIGN_TIMESTAMP_URL = $TimestampUrl
        $env:FINSEERR_SIGN_NO_TIMESTAMP = if ($NoTimestamp) { '1' } else { '' }
        $env:FINSEERR_SIGN_ALLOW_UNTRUSTED_ROOT = if ($AllowUntrustedRoot) { '1' } else { '' }
        $env:FINSEERR_SIGN_SIGNTOOL_PATH = $SignToolPath
        $env:FINSEERR_SIGN_DESCRIPTION = 'FinSeerr'

        Write-Host "Signing staged FinSeerr.exe..."
        & $signScript -File $stagedExe
        if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {
            throw 'Failed to sign FinSeerr.exe.'
        }
    } else {
        Write-Warning 'Building UNSIGNED local test artifacts (-Unsigned). Do not distribute.'
    }

    $portableOutName = "FinSeerr-$version-windows-x64-portable$suffix.exe"
    $portableOutPath = Join-Path $resolvedOutputDir $portableOutName
    Copy-Item -LiteralPath $stagedExe -Destination $portableOutPath -Force

    $artifacts = [Collections.Generic.List[string]]::new()
    $artifacts.Add($portableOutPath)

    if (-not $SkipInstaller) {
        $setupBaseName = "FinSeerr-$version-windows-x64-setup$suffix"
        $setupOutPath = Join-Path $resolvedOutputDir "$setupBaseName.exe"
        if (Test-Path -LiteralPath $setupOutPath) {
            Remove-Item -LiteralPath $setupOutPath -Force
        }

        $isccArgs = [Collections.Generic.List[string]]::new()
        $isccArgs.Add("/DAppVersion=$version")
        $isccArgs.Add("/DAppPublisher=$Publisher")
        $isccArgs.Add("/DPayloadExe=$stagedExe")
        $isccArgs.Add("/DLicensesDir=$licensesStage")
        $isccArgs.Add("/DSetupIcon=$setupIcon")
        $isccArgs.Add("/DOutputDir=$resolvedOutputDir")
        $isccArgs.Add("/DOutputBaseFilename=$setupBaseName")
        $isccArgs.Add("/DEnableSigning=$(if ($Unsigned) { '0' } else { '1' })")

        if (-not $Unsigned) {
            $env:FINSEERR_SIGN_DESCRIPTION = 'FinSeerr Installer'
            $pwshExe = (Get-Process -Id $PID).Path
            $signCmd = '$q' + (Format-InnoSignToken $pwshExe) + '$q -NoProfile -ExecutionPolicy Bypass -File $q' + (Format-InnoSignToken $signScript) + '$q -File $f'
            $isccArgs.Add("/Sfinseerr=$signCmd")
        }

        $isccArgs.Add($issPath)

        Write-Host "Building Inno Setup installer: $setupBaseName.exe..."
        & $iscc @isccArgs
        if ($LASTEXITCODE -ne 0) {
            throw "ISCC.exe failed with exit code $LASTEXITCODE."
        }
        if (-not (Test-Path -LiteralPath $setupOutPath -PathType Leaf)) {
            throw "Expected installer output not found: $setupOutPath"
        }

        $setupInfo = [Diagnostics.FileVersionInfo]::GetVersionInfo($setupOutPath)
        if ($setupInfo.ProductName -cne 'FinSeerr' -or $setupInfo.ProductVersion -cne $version) {
            throw "Unexpected installer version metadata: ProductName='$($setupInfo.ProductName)', ProductVersion='$($setupInfo.ProductVersion)'."
        }

        if (-not $Unsigned) {
            $setupSig = Get-AuthenticodeSignature -LiteralPath $setupOutPath
            if (-not $setupSig.SignerCertificate) {
                throw "Installer executable is missing an Authenticode signature: $setupOutPath"
            }
            if (-not $AllowUntrustedRoot -and $setupSig.Status -ne 'Valid') {
                throw "Installer Authenticode signature is not Valid: $($setupSig.Status) ($($setupSig.StatusMessage))"
            }
        }

        $artifacts.Add($setupOutPath)
    }

    # Hash final outputs strictly AFTER all signing steps complete.
    $sumsPath = Join-Path $resolvedOutputDir 'SHA256SUMS.txt'
    $sumLines = foreach ($artifact in $artifacts) {
        $hash = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $([IO.Path]::GetFileName($artifact))"
    }
    Set-Content -LiteralPath $sumsPath -Value $sumLines -Encoding ascii

    Write-Host ''
    Write-Host "Windows distribution outputs ($version$(if ($Unsigned) { ', UNSIGNED' } else { ', SIGNED' })):"
    foreach ($line in $sumLines) {
        Write-Host "  $line"
    }
    Write-Host "Directory: $resolvedOutputDir"
} finally {
    foreach ($name in $signEnvNames) {
        [Environment]::SetEnvironmentVariable($name, $savedEnv[$name], 'Process')
    }
    if (Test-Path -LiteralPath $runStage) {
        $stage = Get-Item -LiteralPath $runStage -Force
        $expectedParent = (Resolve-Path -LiteralPath (Join-Path $targetRoot 'distribution/windows')).ProviderPath
        if ($stage.Parent.FullName -ne $expectedParent -or $stage.Name -notmatch '^stage-[0-9.]+-[0-9a-f]{32}$' -or
            ($stage.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Unexpected staging directory. Cleanup skipped.'
        }
        Remove-Item -LiteralPath $stage.FullName -Recurse -Force
    }
}
