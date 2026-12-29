#Requires -Version 7.2
<#
.SYNOPSIS
  Prepare private x86_64 build inputs under .toolchain/windows-sdk.
.DESCRIPTION
  The default is offline. Reuse a verified installation or restore the local
  archive. -SourceRoot imports an existing xwin splat directory or its parent.
  -Download permits a pinned xwin bootstrap if neither local input is usable.
  xwin prompts for the Microsoft licence unless the caller explicitly confirms
  acceptance with -AcceptSdkLicense. See https://go.microsoft.com/fwlink/?LinkId=2086102
  Never ship the .toolchain directory or its caches with the application.
.EXAMPLE
  .\scripts\setup-sdk.ps1 -Offline
.EXAMPLE
  .\scripts\setup-sdk.ps1 -SourceRoot D:\build-inputs\windows-sdk
.EXAMPLE
  .\scripts\setup-sdk.ps1 -VerifyOnly
.EXAMPLE
  .\scripts\setup-sdk.ps1 -Download
#>
[CmdletBinding()]
param(
    [switch] $Offline,
    [switch] $VerifyOnly,
    [string] $SourceRoot,
    [switch] $Download,
    [switch] $AcceptSdkLicense
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if (!$IsWindows) { throw 'Windows x86_64 build inputs require PowerShell on Windows.' }
if ($Download -and ($Offline -or $VerifyOnly -or $SourceRoot)) {
    throw 'Use -Download separately from -Offline, -VerifyOnly and -SourceRoot.'
}
if ($AcceptSdkLicense -and !$Download) { throw '-AcceptSdkLicense applies only to -Download.' }

$lock = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'sdk.lock.json') -Raw | ConvertFrom-Json
if ($lock.schema -ne 1) { throw 'Unsupported SDK lock schema.' }
$toolchain = Join-Path (Split-Path -Parent $PSScriptRoot) '.toolchain'
$installed = Join-Path $toolchain 'windows-sdk'
$cacheRoot = Join-Path $toolchain 'cache'
$cache = Join-Path $cacheRoot 'sdk'
$archive = Join-Path $cache $lock.archive.name
foreach ($folder in @($toolchain, $installed, $cacheRoot, $cache)) {
    if ([IO.Directory]::Exists($folder) -and ([IO.File]::GetAttributes($folder) -band [IO.FileAttributes]::ReparsePoint)) {
        throw "SDK storage must be local to this project: $folder"
    }
}

function Get-SdkFileHash([string] $File) {
    $stream = [IO.File]::OpenRead($File)
    try {
        return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream)).ToLowerInvariant()
    } finally { $stream.Dispose() }
}

function Get-SdkFiles([string] $Directory) {
    $base = [IO.Path]::GetFullPath($Directory)
    $entries = [Collections.Generic.List[string]]::new()
    $pending = [Collections.Generic.Stack[string]]::new()
    $pending.Push($base)
    while ($pending.Count -gt 0) {
        $dir = $pending.Pop()
        if ([IO.File]::GetAttributes($dir) -band [IO.FileAttributes]::ReparsePoint) {
            throw "Linked SDK directories are not supported: $dir"
        }
        foreach ($entry in [IO.DirectoryInfo]::new($dir).EnumerateFileSystemInfos()) {
            if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Linked SDK entries are not supported: $($entry.FullName)"
            }
            if ($entry -is [IO.DirectoryInfo]) {
                $pending.Push($entry.FullName)
            } else {
                $entries.Add([IO.Path]::GetRelativePath($base, $entry.FullName).Replace('\', '/'))
            }
        }
    }
    $entries.Sort([StringComparer]::Ordinal)
    return ,$entries
}

function Get-SdkFingerprint([string] $Directory, [IO.Compression.ZipArchive] $Zip) {
    if ($null -ne $Zip) {
        $files = $Zip.Entries
        if ($files.Count -ne $lock.tree.files) { throw 'Incorrect SDK archive entry count.' }
    } else {
        $files = Get-SdkFiles $Directory
    }
    $manifest = [Text.StringBuilder]::new()
    $total = 0L
    foreach ($item in $files) {
        if ($null -ne $Zip) {
            $name = $item.FullName
            $bytes = $item.Length
            if ($bytes + $total -gt $lock.tree.bytes) { throw 'Oversized SDK archive.' }
            $stream = $item.Open()
            try { $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream)).ToLowerInvariant() }
            finally { $stream.Dispose() }
        } else {
            $name = $item
            $full = [IO.Path]::Combine($Directory, $name)
            $bytes = [IO.FileInfo]::new($full).Length
            $hash = Get-SdkFileHash $full
        }
        $total += $bytes
        $null = $manifest.Append($name).Append([char]9).Append($bytes.ToString([Globalization.CultureInfo]::InvariantCulture)).Append([char]9).Append($hash).Append([char]10)
    }
    $data = [Text.Encoding]::UTF8.GetBytes($manifest.ToString())
    return [ordered]@{
        files = $files.Count
        bytes = $total
        sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data)).ToLowerInvariant()
    }
}

function New-SdkArchive([string] $Directory, [string] $Target) {
    $zip = [IO.Compression.ZipFile]::Open($Target, [IO.Compression.ZipArchiveMode]::Create)
    try {
        $date = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
        foreach ($name in (Get-SdkFiles $Directory)) {
            $entry = $zip.CreateEntry($name, [IO.Compression.CompressionLevel]::Fastest)
            $entry.LastWriteTime = $date
            $entry.ExternalAttributes = 0
            $source = [IO.File]::OpenRead([IO.Path]::Combine($Directory, $name))
            try {
                $output = $entry.Open()
                try { $source.CopyTo($output) } finally { $output.Dispose() }
            } finally { $source.Dispose() }
        }
    } finally { $zip.Dispose() }
}

function Assert-SdkTree([string] $Path, [switch] $Compressed) {
    if ($Compressed) {
        if ((Get-SdkFileHash $Path) -eq $lock.archive.sha256) { return }
        # Different .NET compression versions can encode the same input
        # differently. Check every path, length and content before extraction.
        $zip = [IO.Compression.ZipFile]::OpenRead($Path)
        try { $actual = Get-SdkFingerprint -Zip $zip } finally { $zip.Dispose() }
    } else {
        $actual = Get-SdkFingerprint $Path
    }
    if ($actual.files -ne $lock.tree.files -or $actual.bytes -ne $lock.tree.bytes -or $actual.sha256 -ne $lock.tree.sha256) {
        throw "SDK integrity mismatch in $Path (found $($actual.files) files, SHA256 $($actual.sha256))."
    }
}

function Get-PinnedSdkDownload([string] $Uri, [string] $Path, [string] $Hash) {
    if (![IO.File]::Exists($Path)) {
        $part = "$Path.$([Guid]::NewGuid().ToString('N')).partial"
        Invoke-WebRequest -Uri $Uri -OutFile $part -TimeoutSec 180
        if ((Get-SdkFileHash $part) -ne $Hash) { throw "Download hash mismatch for $Uri" }
        [IO.File]::Move($part, $Path)
    }
    if ((Get-SdkFileHash $Path) -ne $Hash) { throw "Cached download hash mismatch for $Path" }
}

function Invoke-SdkXwin([string] $Output) {
    $xwin = $lock.xwin
    $vs = $lock.visualStudio
    $tarball = Join-Path $cache $xwin.file
    Get-PinnedSdkDownload $xwin.url $tarball $xwin.sha256
    $exe = Join-Path $cache $xwin.exe
    if (![IO.File]::Exists($exe)) {
        $tar = Join-Path ([Environment]::SystemDirectory) 'tar.exe'
        & $tar -xzf $tarball -C $cache
        if ($LASTEXITCODE) { throw "xwin archive extraction failed ($LASTEXITCODE)." }
    }
    if ((Get-SdkFileHash $exe) -ne $xwin.exeSha256) { throw 'xwin executable hash mismatch.' }
    if ((& $exe --version) -ne "xwin $($xwin.version)") { throw 'Unexpected xwin version.' }

    # The channel payload ID names xwin's cache entry. Microsoft serves bytes
    # with a different digest. Verify those bytes separately before xwin runs.
    $xcache = Join-Path $cache 'xwin-cache'
    $dl = Join-Path $xcache 'dl'
    $null = [IO.Directory]::CreateDirectory($dl)
    $vsman = Join-Path $dl "pkg_manifest_$($vs.channelId).vsman"
    Get-PinnedSdkDownload $vs.url $vsman $vs.sha256
    $manifest = Join-Path $cache 'vs-channel.json'
    @{ channelItems = @(@{
        id = 'Microsoft.VisualStudio.Manifests.VisualStudio'
        version = $vs.version
        type = 'Manifest'
        payloads = @(@{ fileName = 'VisualStudio.vsman'; sha256 = $vs.channelId; size = $vs.bytes; url = $vs.url })
    }) } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $manifest -Encoding utf8NoBOM

    $options = @('--manifest', $manifest, '--cache-dir', $xcache,
        '--arch', $lock.architecture, '--variant', $lock.variant,
        '--sdk-version', $lock.sdk, '--crt-version', $lock.crt,
        '--http-retry', '2', '--timeout', '180s')
    if ($AcceptSdkLicense) { $options += '--accept-license' }
    $options += @('splat', '--disable-symlinks', '--output', $Output)
    & $exe @options
    if ($LASTEXITCODE) { throw "xwin failed ($LASTEXITCODE)." }
}

$description = "Windows SDK $($lock.sdkPackage), CRT $($lock.crt) ($($lock.architecture)), xwin $($lock.xwin.version)"
if ($VerifyOnly) {
    Assert-SdkTree $installed
    if ([IO.File]::Exists($archive)) { Assert-SdkTree $archive -Compressed }
    Write-Host "Verified $description, $($lock.tree.files) files, SHA256 $($lock.tree.sha256)"
    return
}

$source = $null
if ($SourceRoot) {
    $source = (Resolve-Path -LiteralPath $SourceRoot).ProviderPath
    if ([IO.Directory]::Exists((Join-Path $source 'windows-sdk'))) { $source = Join-Path $source 'windows-sdk' }
    Assert-SdkTree $source
}
$ready = $false
if ([IO.Directory]::Exists($installed)) {
    try {
        Assert-SdkTree $installed
        $ready = $true
        if (!$source) { $source = $installed }
    } catch { Write-Warning $_.Exception.Message }
}
$null = [IO.Directory]::CreateDirectory($cache)
$id = [Guid]::NewGuid().ToString('N')
$stage = Join-Path $cache "sdk-stage-$id"
$cached = $false
if ([IO.File]::Exists($archive)) {
    try {
        Assert-SdkTree $archive -Compressed
        $cached = $true
    } catch {
        if (!$source -and !$Download) { throw }
        Write-Warning $_.Exception.Message
    }
}
if (!$cached) {
    if (!$source) {
        if (!$Download) {
            throw "No verified SDK found. Supply -SourceRoot, restore $archive, or use -Download."
        }
        Invoke-SdkXwin $stage
        Assert-SdkTree $stage
        $source = $stage
    }
    $pendingZip = Join-Path $cache "sdk-$id.zip"
    New-SdkArchive $source $pendingZip
    Assert-SdkTree $pendingZip -Compressed
    if ([IO.File]::Exists($archive)) { [IO.File]::Move($archive, "$archive.previous-$id") }
    [IO.File]::Move($pendingZip, $archive)
}
if (!$ready) {
    if (![IO.Directory]::Exists($stage)) {
        [IO.Compression.ZipFile]::ExtractToDirectory($archive, $stage)
        Assert-SdkTree $stage
    }
    # Only replace the old directory after the entire staged tree verifies.
    $backup = Join-Path $cache "previous-sdk-$id"
    if ([IO.Directory]::Exists($installed)) { [IO.Directory]::Move($installed, $backup) }
    try { [IO.Directory]::Move($stage, $installed) }
    catch {
        if ([IO.Directory]::Exists($backup) -and ![IO.Directory]::Exists($installed)) {
            [IO.Directory]::Move($backup, $installed)
        }
        throw
    }
}
Write-Host "Ready $description, $($lock.tree.files) files at $installed"
