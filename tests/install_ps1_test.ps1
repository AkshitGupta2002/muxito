#requires -Version 5.1
<#
Tests for install.ps1 on Windows.

They build local release archives from target\release\muxito.exe and run the
installer in "local archive" mode (-Archive/-Checksum), so no network, no
published release and no administrator rights are needed.

    cargo build --release
    powershell -NoProfile -ExecutionPolicy Bypass -File tests\install_ps1_test.ps1
#>
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$installer = Join-Path $root 'install.ps1'
$exe = Join-Path $root 'target\release\muxito.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    Write-Host "install_ps1_test: $exe not found; run: cargo build --release"
    exit 1
}
# Read Cargo.toml as an explicit array of lines, then pick the package
# version line by regex, so a single matching line cannot turn into a scalar.
$cargo = @(Get-Content -LiteralPath (Join-Path $root 'Cargo.toml'))
$versionLine = @($cargo | Where-Object { $_ -match '^version = "([^"]+)"$' } | Select-Object -First 1)[0]
$version = $versionLine -replace '^version = "([^"]+)"$', '$1'
$tag = "v$version"
$top = "muxito-$tag-windows-x86_64"

$work = Join-Path $env:TEMP ("muxito-ps1-test-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work -Force | Out-Null

$script:Passed = 0
$script:Failed = 0

function Invoke-Installer {
    param([string[]]$Arguments)
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $installer @Arguments 2>&1 | Out-String
    return @{ Code = $LASTEXITCODE; Output = $out }
}

function Check {
    param([string]$Name, [bool]$Condition, [string]$Detail = '')
    if ($Condition) {
        Write-Host "ok   $Name"
        $script:Passed++
    } else {
        Write-Host "FAIL $Name $Detail"
        $script:Failed++
    }
}

function New-TestArchive {
    param([string]$ZipPath, [switch]$Traversal)
    $stage = Join-Path $work ("stage-" + [Guid]::NewGuid().ToString('N'))
    $dir = Join-Path $stage $top
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
    Copy-Item -LiteralPath $exe -Destination (Join-Path $dir 'muxito.exe')
    'MIT' | Set-Content -LiteralPath (Join-Path $dir 'LICENSE')
    'readme' | Set-Content -LiteralPath (Join-Path $dir 'README.md')
    if ($Traversal) {
        Add-Type -AssemblyName System.IO.Compression
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $zip = [IO.Compression.ZipFile]::Open($ZipPath, 'Create')
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Join-Path $dir 'muxito.exe'), "$top/muxito.exe")
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Join-Path $dir 'LICENSE'), "$top/../evil.txt")
        $zip.Dispose()
    } else {
        Compress-Archive -Path $dir -DestinationPath $ZipPath -Force
    }
    $hash = (Get-FileHash -LiteralPath $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $(Split-Path -Leaf $ZipPath)" | Set-Content -LiteralPath "$ZipPath.sha256"
}

try {
    # 1. help
    $r = Invoke-Installer @('-Help')
    Check 'help' ($r.Code -eq 0 -and $r.Output -match 'Usage:') $r.Output

    # 2. fresh install from a local archive
    $zip = Join-Path $work "$top.zip"
    New-TestArchive -ZipPath $zip
    $dest = Join-Path $work 'bin'
    $r = Invoke-Installer @('-Archive', $zip, '-Checksum', "$zip.sha256", '-Dir', $dest)
    Check 'fresh install exits 0' ($r.Code -eq 0) $r.Output
    Check 'checksum and install reported' ($r.Output -match 'Verifying checksum\.\.\. OK' -and $r.Output -match 'Installing\.\.\. OK') $r.Output
    $installed = Join-Path $dest 'muxito.exe'
    $installedVersion = (& $installed --version | Out-String).Trim()
    Check 'installed binary reports the version' ($installedVersion -eq "muxito $version") $installedVersion
    # The tag (a pre-release such as v0.3.0-rc.1 for a release candidate) is
    # derived from the archive file name when -Version is not given.
    $releaseLine = 'Release: ' + [regex]::Escape($tag)
    Check 'tag derived from the archive name' ($r.Output -match $releaseLine) $r.Output

    # 2b. a version without the leading "v" normalises to the same tag
    $destNoV = Join-Path $work 'bin-nov'
    $r = Invoke-Installer @('-Version', $version, '-Archive', $zip, '-Checksum', "$zip.sha256", '-Dir', $destNoV)
    Check 'version without v is accepted' ($r.Code -eq 0 -and $r.Output -match $releaseLine) $r.Output

    # 2c. a version with characters outside the accepted set is refused
    $r = Invoke-Installer @('-Version', 'v0.3.0/../evil')
    Check 'invalid version is rejected' ($r.Code -ne 0 -and $r.Output -match 'invalid version') $r.Output

    # 3. update over an existing installation
    $before = (Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash
    $r = Invoke-Installer @('-Version', $tag, '-Archive', $zip, '-Checksum', "$zip.sha256", '-Dir', $dest)
    Check 'update exits 0' ($r.Code -eq 0) $r.Output

    # 4. invalid checksum preserves the existing binary. The archive keeps the
    # canonical release file name in its own directory: install.ps1 derives the
    # release tag from it, so the run must reach the checksum verification.
    $badDir = Join-Path $work 'bad'
    New-Item -ItemType Directory -Path $badDir -Force | Out-Null
    $badZip = Join-Path $badDir "$top.zip"
    New-TestArchive -ZipPath $badZip
    # A one-line checksum file comes back from Get-Content as a single string,
    # not a one-element array, so indexing [0] would give a System.Char. Read
    # the raw text (trimmed) and replace the hash part instead.
    $checksumText = (Get-Content -LiteralPath "$badZip.sha256" -Raw).Trim()
    $broken = '0' * 64 + $checksumText.Substring(64)
    Set-Content -LiteralPath "$badZip.sha256" -Value $broken
    $r = Invoke-Installer @('-Archive', $badZip, '-Checksum', "$badZip.sha256", '-Dir', $dest)
    $after = (Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash
    Check 'bad checksum fails' ($r.Code -ne 0 -and $r.Output -match 'checksum mismatch') $r.Output
    Check 'bad checksum keeps the existing binary' ($before -eq $after)

    # 5. archive with a path traversal entry is refused. Canonical file name
    # and a valid checksum, so the failure must come from archive inspection.
    $evilDir = Join-Path $work 'evil'
    New-Item -ItemType Directory -Path $evilDir -Force | Out-Null
    $evil = Join-Path $evilDir "$top.zip"
    New-TestArchive -ZipPath $evil -Traversal
    $evilDest = Join-Path $work 'evilbin'
    $r = Invoke-Installer @('-Archive', $evil, '-Checksum', "$evil.sha256", '-Dir', $evilDest)
    Check 'path traversal is refused' ($r.Code -ne 0 -and $r.Output -match 'parent directory reference') $r.Output
    Check 'path traversal installs nothing' (-not (Test-Path -LiteralPath (Join-Path $evilDest 'muxito.exe')))

    # 6. missing archive fails cleanly (same directory layout, file absent)
    $missing = Join-Path (Join-Path $work 'missing') "$top.zip"
    New-Item -ItemType Directory -Path (Split-Path -Parent $missing) -Force | Out-Null
    $r = Invoke-Installer @('-Archive', $missing, '-Checksum', "$zip.sha256", '-Dir', $dest)
    Check 'missing archive fails' ($r.Code -ne 0 -and $r.Output -match 'not found') $r.Output

    # 7. an unrelated muxito.exe is not overwritten
    $other = Join-Path $work 'other'
    New-Item -ItemType Directory -Path $other -Force | Out-Null
    'not a binary' | Set-Content -LiteralPath (Join-Path $other 'muxito.exe')
    $r = Invoke-Installer @('-Archive', $zip, '-Checksum', "$zip.sha256", '-Dir', $other)
    $kept = Get-Content -LiteralPath (Join-Path $other 'muxito.exe') -Raw
    Check 'unrelated file is refused' ($r.Code -ne 0 -and $r.Output -match 'refusing to replace') $r.Output
    Check 'unrelated file is unchanged' ($kept -match 'not a binary')
} finally {
    if (Test-Path -LiteralPath $work) {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Write-Host ''
Write-Host "$script:Passed passed, $script:Failed failed"
if ($script:Failed -ne 0) { exit 1 }
exit 0

