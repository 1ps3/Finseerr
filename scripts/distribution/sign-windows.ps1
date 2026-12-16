#Requires -Version 7.0
<#
.SYNOPSIS
    Signs and verifies a single Windows PE file using Authenticode without modifying certificate stores.

.DESCRIPTION
    Supports signing via an existing Windows certificate store entry (-CertThumbprint or -CertSubjectName),
    or a custom
    signing script (-CustomSignScript, e.g. HSM/cloud signing).

    Can be invoked directly or via Inno Setup's /S SignTool hook using process-scoped FINSEERR_SIGN_*
    environment variables so no secrets appear in Inno Setup command lines or logs.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateNotNullOrEmpty()]
    [string]$File,

    [string]$CertThumbprint = $env:FINSEERR_SIGN_CERT_THUMBPRINT,
    [string]$CertSubjectName = $env:FINSEERR_SIGN_CERT_SUBJECT,

    [ValidateSet('CurrentUser', 'LocalMachine')]
    [string]$CertStoreLocation = $(if ($env:FINSEERR_SIGN_CERT_STORE_LOCATION) { $env:FINSEERR_SIGN_CERT_STORE_LOCATION } else { 'CurrentUser' }),

    [string]$CertStoreName = $(if ($env:FINSEERR_SIGN_CERT_STORE_NAME) { $env:FINSEERR_SIGN_CERT_STORE_NAME } else { 'My' }),
    [string]$CustomSignScript = $env:FINSEERR_SIGN_CUSTOM_SCRIPT,
    [string]$TimestampUrl = $env:FINSEERR_SIGN_TIMESTAMP_URL,
    [switch]$NoTimestamp,
    [switch]$AllowUntrustedRoot,
    [string]$SignToolPath = $env:FINSEERR_SIGN_SIGNTOOL_PATH,
    [string]$Description = $(if ($env:FINSEERR_SIGN_DESCRIPTION) { $env:FINSEERR_SIGN_DESCRIPTION } else { 'FinSeerr' })
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not $IsWindows) {
    throw 'scripts/distribution/sign-windows.ps1 requires Windows.'
}

$useNoTimestamp = if ($PSBoundParameters.ContainsKey('NoTimestamp')) {
    $NoTimestamp.IsPresent
} else {
    $env:FINSEERR_SIGN_NO_TIMESTAMP -eq '1'
}

$useAllowUntrustedRoot = if ($PSBoundParameters.ContainsKey('AllowUntrustedRoot')) {
    $AllowUntrustedRoot.IsPresent
} else {
    $env:FINSEERR_SIGN_ALLOW_UNTRUSTED_ROOT -eq '1'
}

function Resolve-SignTool([string]$ExplicitPath) {
    if ($ExplicitPath) {
        $resolved = [IO.Path]::GetFullPath($ExplicitPath, $PWD.Path)
        if (-not (Test-Path -LiteralPath $resolved -PathType Leaf)) {
            throw "Specified signtool.exe not found: $resolved"
        }
        return $resolved
    }

    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $kitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    if (Test-Path -LiteralPath $kitsRoot -PathType Container) {
        $candidates = Get-ChildItem -LiteralPath $kitsRoot -Directory |
            ForEach-Object {
                $ver = $null
                $exe = Join-Path $_.FullName 'x64\signtool.exe'
                if ([version]::TryParse($_.Name, [ref]$ver) -and (Test-Path -LiteralPath $exe -PathType Leaf)) {
                    [pscustomobject]@{ Version = $ver; Path = $exe }
                }
            } |
            Sort-Object Version -Descending

        if ($candidates) {
            return ($candidates | Select-Object -First 1).Path
        }
    }

    throw 'signtool.exe not found. Install the Windows 10/11 SDK Signing Tools or pass -SignToolPath.'
}

$target = [IO.Path]::GetFullPath($File, $PWD.Path)
if (-not (Test-Path -LiteralPath $target -PathType Leaf)) {
    throw "File to sign does not exist: $target"
}
if ([IO.File]::GetAttributes($target).HasFlag([IO.FileAttributes]::ReparsePoint)) {
    throw "Refusing to sign a reparse point or symlink: $target"
}

$modes = @(@(
    [bool]$CertThumbprint,
    [bool]$CertSubjectName,
    [bool]$CustomSignScript
) | Where-Object { $_ })

if ($modes.Count -ne 1) {
    throw 'Specify exactly one signing method: -CertThumbprint, -CertSubjectName, or -CustomSignScript.'
}

if ($useNoTimestamp -and $TimestampUrl) {
    throw 'Do not combine -TimestampUrl with -NoTimestamp.'
}
if (-not $useNoTimestamp) {
    if (-not $TimestampUrl) {
        throw 'Supply -TimestampUrl <https://...> for RFC 3161 timestamping, or pass -NoTimestamp explicitly for offline/non-release signing.'
    }
    $parsedUri = $null
    if (-not [Uri]::TryCreate($TimestampUrl, [UriKind]::Absolute, [ref]$parsedUri) -or $parsedUri.Scheme -ne 'https') {
        throw "TimestampUrl must be an absolute https:// URL: $TimestampUrl"
    }
}

$signTool = Resolve-SignTool $SignToolPath

if ($CustomSignScript) {
    $scriptPath = [IO.Path]::GetFullPath($CustomSignScript, $PWD.Path)
    if (-not (Test-Path -LiteralPath $scriptPath -PathType Leaf)) {
        throw "CustomSignScript not found: $scriptPath"
    }
    $customParams = @{ File = $target }
    if ($TimestampUrl) {
        $customParams['TimestampUrl'] = $TimestampUrl
    }
    if ($useNoTimestamp) {
        $customParams['NoTimestamp'] = $true
    }
    & $scriptPath @customParams
    if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {
        throw "CustomSignScript failed for $target with exit code $LASTEXITCODE."
    }
} else {
    $signArgs = [Collections.Generic.List[string]]::new()
    $signArgs.Add('sign')
    $signArgs.Add('/v')
    $signArgs.Add('/fd')
    $signArgs.Add('SHA256')
    if ($Description) {
        $signArgs.Add('/d')
        $signArgs.Add($Description)
    }

    if ($CertThumbprint) {
        $cleanThumbprint = ($CertThumbprint -replace '[\s:-]', '').ToUpperInvariant()
        if ($cleanThumbprint -notmatch '^[0-9A-F]{40}$') {
            throw 'CertThumbprint must be a 40-character hexadecimal SHA-1 thumbprint.'
        }
        $signArgs.Add('/s')
        $signArgs.Add($CertStoreName)
        if ($CertStoreLocation -eq 'LocalMachine') {
            $signArgs.Add('/sm')
        }
        $signArgs.Add('/sha1')
        $signArgs.Add($cleanThumbprint)
    } elseif ($CertSubjectName) {
        $signArgs.Add('/s')
        $signArgs.Add($CertStoreName)
        if ($CertStoreLocation -eq 'LocalMachine') {
            $signArgs.Add('/sm')
        }
        $signArgs.Add('/n')
        $signArgs.Add($CertSubjectName)
    }

    if (-not $useNoTimestamp) {
        $signArgs.Add('/tr')
        $signArgs.Add($TimestampUrl)
        $signArgs.Add('/td')
        $signArgs.Add('SHA256')
    }

    $signArgs.Add($target)

    & $signTool @signArgs
    if ($LASTEXITCODE -ne 0) {
        throw "signtool sign failed for $target with exit code $LASTEXITCODE."
    }
}

# Verify embedded Authenticode signature immediately after signing.
$sig = Get-AuthenticodeSignature -LiteralPath $target
if (-not $sig -or -not $sig.SignerCertificate) {
    throw "No Authenticode signature found on $target after signing."
}

if ($useAllowUntrustedRoot) {
    if ($sig.Status -eq 'HashMismatch' -or $sig.Status -eq 'NotSigned' -or $sig.Status -eq 'NotSupportedFileFormat') {
        throw "Authenticode signature integrity failed for ${target}: $($sig.Status) ($($sig.StatusMessage))"
    }
    if ($sig.Status -ne 'Valid') {
        Write-Warning "Signed $target with unverified OS trust chain ($($sig.Status): $($sig.StatusMessage)). Do not distribute without a trusted root or public code-signing certificate."
    }
} else {
    $verifyArgs = [Collections.Generic.List[string]]::new()
    $verifyArgs.Add('verify')
    $verifyArgs.Add('/pa')
    $verifyArgs.Add('/v')
    if (-not $useNoTimestamp) {
        $verifyArgs.Add('/tw')
    }
    $verifyArgs.Add($target)

    & $signTool @verifyArgs
    if ($LASTEXITCODE -ne 0) {
        throw "signtool verify failed for $target with exit code $LASTEXITCODE."
    }
    if ($sig.Status -ne 'Valid') {
        throw "Get-AuthenticodeSignature did not report Valid for ${target}: $($sig.Status) ($($sig.StatusMessage))"
    }
}

Write-Host "Verified Authenticode signature on $target (Subject: $($sig.SignerCertificate.Subject); Timestamp: $(if ($sig.TimeStamperCertificate) { $sig.TimeStamperCertificate.Subject } else { 'none' }))"
