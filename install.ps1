<#
.SYNOPSIS
muxito installer for Windows.

.DESCRIPTION
Downloads the prebuilt muxito release for Windows x86_64, verifies its SHA-256
checksum, inspects the archive and installs muxito.exe into a per-user
directory (default: %LOCALAPPDATA%\Programs\muxito).

The installer never needs administrator rights, never changes machine-wide
settings and never modifies the PowerShell execution policy. It installs
muxito.exe only; monitoring remote Linux hosts also needs the OpenSSH client
("ssh.exe"), which this script checks for and explains how to enable.

.PARAMETER Version
Install a specific release tag, for example v0.3.0 or the pre-release tag
v0.3.0-rc.1. Default: the latest stable release (pre-releases are never picked
automatically).

.PARAMETER Dir
Install directory. Default: %LOCALAPPDATA%\Programs\muxito.

.PARAMETER Archive
Install from a release archive that is already on disk (with -Checksum). Used
for offline installs and by tests.

.PARAMETER Checksum
The .sha256 file that belongs to -Archive.

.PARAMETER AddToPath
Append the install directory to the *user* PATH. Without this switch the
script only prints the PATH instructions.

.PARAMETER Help
Show this text and exit.

.EXAMPLE
irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.ps1 | iex

.EXAMPLE
.\install.ps1 -Version v0.3.0 -Dir C:\tools\muxito -AddToPath
#>
[CmdletBinding()]
param(
    [string]$Version = '',
    [string]$Dir = '',
    [string]$Archive = '',
    [string]$Checksum = '',
    [switch]$AddToPath,
    [switch]$Help
)

$ErrorActionPreference = 'Stop'
$Repo = 'AkshitGupta2002/muxito'
$RepoUrl = "https://github.com/$Repo"
$ApiLatest = "https://api.github.com/repos/$Repo/releases/latest"
$Prog = 'muxito-install'

function Write-Info([string]$Message) { Write-Host $Message }
function Write-Problem([string]$Message) { Write-Host "${Prog}: error: $Message" -ForegroundColor Red }
function Fail([string]$Message) { Write-Problem $Message; exit 1 }

function Show-Usage {
    Write-Host @'
muxito installer for Windows

Usage:
  .\install.ps1 [-Version <TAG>] [-Dir <PATH>] [-AddToPath]
  .\install.ps1 -Archive <ZIP> -Checksum <SHA256FILE> [-Dir <PATH>]
  .\install.ps1 -Help

Options:
  -Version <TAG>   install a specific release (for example v0.3.0 or the
                   pre-release tag v0.3.0-rc.1); default: the latest stable
                   release, which never picks a pre-release automatically
  -Dir <PATH>      install directory (default: %LOCALAPPDATA%\Programs\muxito)
  -Archive <ZIP>   install from a local archive (requires -Checksum)
  -Checksum <FILE> the .sha256 file that belongs to -Archive
  -AddToPath       append the install directory to the user PATH
  -Help            show this help

The installer downloads the release archive over HTTPS, verifies its SHA-256
checksum, inspects the archive and installs muxito.exe. It never uses
administrator rights and never changes machine-wide settings.
'@
}

if ($Help) { Show-Usage; exit 0 }

if ($PSVersionTable.PSVersion.Major -lt 5) {
    Fail 'PowerShell 5.1 or newer is required'
}
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    Fail 'this installer is for Windows; on Linux and macOS use install.sh'
}
$arch = $env:PROCESSOR_ARCHITECTURE
if ($arch -ne 'AMD64') {
    if ($arch -eq 'ARM64') {
        Fail "Windows on ARM ($arch) is not supported yet; Windows builds are published for x86_64 only"
    }
    Fail "unsupported architecture: $arch (Windows builds are published for x86_64 only)"
}
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
    # Older PowerShell hosts without TLS 1.2 names: the default stays in place.
}

if (-not $Dir) {
    $base = $env:LOCALAPPDATA
    if (-not $base) { $base = [Environment]::GetFolderPath('LocalApplicationData') }
    if (-not $base) { Fail 'cannot determine LOCALAPPDATA; pass -Dir <PATH>' }
    $Dir = Join-Path $base 'Programs\muxito'
}
$Dir = $Dir.TrimEnd('\')

Write-Info 'muxito installer'
Write-Info ''
Write-Info "Platform: Windows $arch"

if ($Archive -and -not $Checksum) { Fail '-Archive also needs -Checksum' }
if ($Checksum -and -not $Archive) { Fail '-Checksum also needs -Archive' }

function Normalize-Tag([string]$Candidate) {
    if ($Candidate -match '^v[0-9][0-9A-Za-z.+-]*$') { return $Candidate }
    if ($Candidate -match '^[0-9][0-9A-Za-z.+-]*$') { return "v$Candidate" }
    return ''
}

$Tag = ''
if ($Version) {
    $Tag = Normalize-Tag $Version
    if (-not $Tag) { Fail "invalid version '$Version' (expected something like v0.3.0 or v0.3.0-rc.1)" }
} elseif ($Archive) {
    # Derive the tag from muxito-<tag>-windows-x86_64.zip for local archives.
    $leaf = Split-Path -Leaf $Archive
    if ($leaf -match '^muxito-(.+)-windows-x86_64\.zip$') {
        $Tag = Normalize-Tag $Matches[1]
    }
    if (-not $Tag) { Fail "cannot tell the release tag from '$leaf'; pass -Version <TAG>" }
} else {
    try {
        $release = Invoke-RestMethod -Uri $ApiLatest -UseBasicParsing -Headers @{ 'User-Agent' = 'muxito-install' }
        $Tag = Normalize-Tag ([string]$release.tag_name)
    } catch {
        Fail "could not determine the latest release ($($_.Exception.Message)); pass -Version v0.3.0 explicitly"
    }
    if (-not $Tag) { Fail 'could not determine the latest release tag; pass -Version v0.3.0 explicitly' }
}

$Top = "muxito-$Tag-windows-x86_64"
$ArchiveName = "$($Top).zip"
$ChecksumName = "$($ArchiveName).sha256"
Write-Info "Release: $Tag"

$Work = Join-Path ([IO.Path]::GetTempPath()) ("muxito-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Work -Force | Out-Null

try {
    $zipPath = Join-Path $Work $ArchiveName
    $sumPath = Join-Path $Work $ChecksumName
    if ($Archive) {
        if (-not (Test-Path -LiteralPath $Archive -PathType Leaf)) {
            Fail "archive file not found: $Archive"
        }
        if (-not (Test-Path -LiteralPath $Checksum -PathType Leaf)) {
            Fail "checksum file not found: $Checksum"
        }
        Copy-Item -LiteralPath $Archive -Destination $zipPath
        Copy-Item -LiteralPath $Checksum -Destination $sumPath
    } else {
        $baseUrl = "$RepoUrl/releases/download/$Tag"
        Write-Info 'Downloading release archive...'
        try {
            Invoke-WebRequest -Uri "$baseUrl/$ArchiveName" -OutFile $zipPath -UseBasicParsing
            Invoke-WebRequest -Uri "$baseUrl/$ChecksumName" -OutFile $sumPath -UseBasicParsing
        } catch {
            Fail "download failed: $baseUrl/$ArchiveName ($($_.Exception.Message))"
        }
    }

    # --- checksum -----------------------------------------------------------
    # Get-Content returns a single string for a one-line file and an array for
    # a multi-line file. Read the raw text and split the lines explicitly, so
    # the result never depends on that scalar/array switch (PowerShell 5.1/7).
    $expected = ''
    $raw = Get-Content -LiteralPath $sumPath -Raw
    if ($raw) {
        foreach ($line in @($raw -split '\r?\n')) {
            $trimmed = $line.Trim()
            if ($trimmed) {
                $expected = (@($trimmed -split '\s+'))[0].ToLowerInvariant()
                break
            }
        }
    }
    if ($expected -notmatch '^[0-9a-f]{64}$') {
        Fail "the checksum file $ChecksumName does not contain a SHA-256 hash"
    }
    $actual = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        Write-Problem "checksum mismatch for $ArchiveName"
        Write-Problem "  expected: $expected"
        Write-Problem "  actual:   $actual"
        Fail 'the download is corrupt or was tampered with; nothing was installed'
    }
    Write-Info 'Verifying checksum... OK'

    # --- inspect the archive before extracting ------------------------------
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($zipPath)
    $entries = 0
    $hasBinary = $false
    try {
        foreach ($entry in $zip.Entries) {
            $name = $entry.FullName -replace '\\', '/'
            if (-not $name) { continue }
            $entries++
            if ($name.StartsWith('/') -or $name -match '^[A-Za-z]:') {
                Fail "refusing to extract ${ArchiveName}: absolute path $name"
            }
            if ($name -match '(^|/)\.\.(/|$)') {
                Fail "refusing to extract ${ArchiveName}: parent directory reference $name"
            }
            if (-not ($name -eq "$Top/" -or $name -eq $Top -or $name.StartsWith("$Top/"))) {
                Fail "refusing to extract ${ArchiveName}: unexpected entry $name"
            }
            if ($name -eq "$Top/muxito.exe") { $hasBinary = $true }
        }
    } finally {
        $zip.Dispose()
    }
    if ($entries -gt 64) { Fail "refusing to extract ${ArchiveName}: too many entries ($entries)" }
    if (-not $hasBinary) { Fail "$ArchiveName does not contain $Top/muxito.exe" }

    $extractDir = Join-Path $Work 'extract'
    [IO.Compression.ZipFile]::ExtractToDirectory($zipPath, $extractDir)
    $sourceExe = Join-Path (Join-Path $extractDir $Top) 'muxito.exe'
    if (-not (Test-Path -LiteralPath $sourceExe -PathType Leaf)) {
        Fail "$ArchiveName did not contain $Top/muxito.exe"
    }

    # --- install ------------------------------------------------------------
    if (-not (Test-Path -LiteralPath $Dir -PathType Container)) {
        New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    }
    $target = Join-Path $Dir 'muxito.exe'
    if (Test-Path -LiteralPath $target -PathType Leaf) {
        # Never overwrite something that is not a muxito binary.
        $bytes = [IO.File]::ReadAllBytes($target)
        $looksLikeMuxito = $false
        if ($bytes.Length -gt 64 -and $bytes[0] -eq 0x4D -and $bytes[1] -eq 0x5A) {
            $text = [Text.Encoding]::ASCII.GetString($bytes)
            if ($text.Contains('muxito')) { $looksLikeMuxito = $true }
        }
        if (-not $looksLikeMuxito) {
            Fail "$target exists and does not look like a muxito binary; refusing to replace it (remove it or use -Dir)"
        }
    } elseif (Test-Path -LiteralPath $target) {
        Fail "$target exists and is not a regular file; refusing to replace it"
    }
    $staging = Join-Path $Dir (".muxito.new.$PID.exe")
    Copy-Item -LiteralPath $sourceExe -Destination $staging -Force
    Move-Item -LiteralPath $staging -Destination $target -Force
    Write-Info 'Installing... OK'

    # --- verify -------------------------------------------------------------
    $installed = ''
    try {
        $installed = (& $target --version 2>$null | Out-String).Trim()
    } catch {
        Fail "$target was installed but did not run: $($_.Exception.Message)"
    }
    $expectedVersion = "muxito $($Tag.TrimStart('v'))"
    if ($installed -ne $expectedVersion) {
        Fail "unexpected version output from ${target}: '$installed' (expected '$expectedVersion')"
    }

    Write-Info ''
    Write-Info "$installed installed successfully."
    Write-Info "Installed to: $target"
    Write-Info ''

    # --- runtime dependencies (informational) -------------------------------
    $ssh = Get-Command 'ssh.exe' -ErrorAction SilentlyContinue
    if (-not $ssh) {
        Write-Info 'Note: ssh.exe (OpenSSH client) was not found. muxito on Windows monitors'
        Write-Info '      remote Linux hosts over SSH and needs it. Enable it in an elevated'
        Write-Info '      PowerShell: Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0'
        Write-Info ''
    }

    # --- PATH ---------------------------------------------------------------
    $pathEntries = ($env:PATH -split ';') | ForEach-Object { $_.TrimEnd('\') }
    $inPath = $false
    foreach ($entry in $pathEntries) {
        if ($entry -and ($entry -ieq $Dir)) { $inPath = $true }
    }
    if ($inPath) {
        Write-Info 'Run: muxito'
    } else {
        if ($AddToPath) {
            $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
            if (-not $userPath) { $userPath = '' }
            $updated = ($userPath.TrimEnd(';') + ';' + $Dir).TrimStart(';')
            [Environment]::SetEnvironmentVariable('Path', $updated, 'User')
            Write-Info "Added $Dir to your user PATH. Open a new terminal to use it."
            Write-Info "Run: $target"
        } else {
            Write-Info "$Dir is not in your PATH."
            Write-Info "  this session:  `$env:Path = `"$Dir;`$env:Path`""
            Write-Info "  permanently:   re-run with -AddToPath, or add $Dir to your user PATH"
            Write-Info ''
            Write-Info "Run: $target"
        }
    }
} finally {
    if (Test-Path -LiteralPath $Work) {
        Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
    }
}
exit 0
