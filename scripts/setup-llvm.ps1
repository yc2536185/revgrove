#Requires -Version 7.2
<#
.SYNOPSIS
Install or verify the project-local Windows LLVM tools from llvm.lock.json.
.DESCRIPTION
The default is offline. Existing installs, cached tools ZIPs and cached
official packages are reused. -SourceRoot may point to an unpacked LLVM tree
with bin and lib directories. -Download opts in to the official archive only
if no installation or cache exists. -Offline overrides -Download.
-VerifyOnly performs no installation or network access. -Test also compiles,
archives, links, resource-compiles and runs a freestanding C probe.
.EXAMPLE
.\scripts\setup-llvm.ps1 -Offline -VerifyOnly -Test
.EXAMPLE
.\scripts\setup-llvm.ps1 -Download
#>
[CmdletBinding()]
param(
    [string] $SourceRoot,
    [switch] $Download,
    [switch] $Offline,
    [switch] $VerifyOnly,
    [switch] $Test
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'LLVM setup requires 64-bit Windows.' }
$lock = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'llvm.lock.json') -Raw | ConvertFrom-Json -AsHashtable
if ($lock.schema -ne 1 -or $lock.target -ne 'x86_64-pc-windows-msvc') { throw 'Unsupported LLVM lock.' }
$toolchain = Join-Path (Split-Path -Parent $PSScriptRoot) '.toolchain'
$install = Join-Path $toolchain 'llvm'
$cache = Join-Path $toolchain 'cache\llvm'
$bundle = Join-Path $cache "llvm-$($lock.version)-$($lock.target)-tools.zip"
$license = Join-Path $cache "llvm-$($lock.version)-LICENSE.TXT"
$online = $Download -and !$Offline -and !$VerifyOnly

function Assert-LlvmHash([string] $Path, [string] $Expected) {
    if (!(Test-Path -LiteralPath $Path -PathType Leaf) -or
        (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Expected) {
        throw "Missing file or SHA-256 mismatch at $Path"
    }
}

function Assert-LlvmTree([string] $Root) {
    # Verify before running anything, including version checks.
    if (!(Test-Path -LiteralPath $Root -PathType Container)) { throw "No LLVM installation at $Root" }
    if ((Get-Item -LiteralPath $Root).LinkType -or
        (Get-ChildItem -LiteralPath $Root -Recurse -Force -Attributes ReparsePoint)) {
        throw "LLVM tree contains external links at $Root"
    }
    foreach ($name in $lock.binaries.Keys) {
        Assert-LlvmHash (Join-Path $Root "bin\$name") $lock.binaries[$name]
    }
    $resource = Join-Path $Root $lock.resources.path
    $files = @(Get-ChildItem -LiteralPath $resource -Recurse -Force -File)
    if ($files.Length -ne $lock.resources['count'] -or
        ($files | Measure-Object Length -Sum).Sum -ne $lock.resources.bytes) {
        throw "LLVM resource count or size mismatch at $resource"
    }
    [string[]] $lines = foreach ($file in $files) {
        $path = [IO.Path]::GetRelativePath($resource, $file.FullName).Replace('\', '/')
        $path + [char]9 + (Get-FileHash -LiteralPath $file.FullName).Hash
    }
    [Array]::Sort($lines, [StringComparer]::Ordinal)
    $bytes = [Text.Encoding]::UTF8.GetBytes(($lines -join [char]10) + [char]10)
    if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)) -ne $lock.resources.sha256) {
        throw "LLVM resource digest mismatch at $resource"
    }
    $expected = $files.Length + $lock.binaries.Count
    $notice = Join-Path $Root 'LICENSE.TXT'
    if (Test-Path -LiteralPath $notice) {
        Assert-LlvmHash $notice $lock.license.sha256
        $expected++
    }
    if (@(Get-ChildItem -LiteralPath $Root -Recurse -Force -File).Count -ne $expected) {
        throw "Unexpected files in LLVM installation at $Root"
    }
}

function Save-LlvmAsset([string] $Path, $Asset) {
    $temp = Join-Path $cache ([guid]::NewGuid().ToString('N') + '.part')
    Write-Host "Downloading $($Asset.url)"
    Invoke-WebRequest -Uri $Asset.url -OutFile $temp -TimeoutSec 1200
    Assert-LlvmHash $temp $Asset.sha256
    [IO.File]::Move($temp, $Path)
}

function Copy-LlvmSubset([string] $Source, [string] $Stage) {
    $null = New-Item -ItemType Directory -Path (Join-Path $Stage 'bin')
    foreach ($name in $lock.binaries.Keys) {
        Copy-Item -LiteralPath (Join-Path $Source "bin\$name") -Destination (Join-Path $Stage 'bin')
    }
    $resources = Join-Path $Stage $lock.resources.path
    $null = New-Item -ItemType Directory -Path (Split-Path -Parent $resources)
    Copy-Item -LiteralPath (Join-Path $Source $lock.resources.path) -Destination $resources -Recurse
    $sourceLicense = Join-Path $Source 'LICENSE.TXT'
    if (Test-Path -LiteralPath $sourceLicense) {
        Copy-Item -LiteralPath $sourceLicense -Destination $Stage
    } else {
        if ($online -and !(Test-Path -LiteralPath $license)) { Save-LlvmAsset $license $lock.license }
        if (Test-Path -LiteralPath $license) {
            Copy-Item -LiteralPath $license -Destination (Join-Path $Stage 'LICENSE.TXT')
        } else {
            Write-Warning "Offline source contains no top-level LLVM license. See $($lock.license.url)"
        }
    }
}

function Publish-LlvmStage([string] $Stage, [string] $Destination) {
    $root = [IO.Path]::GetFullPath((Join-Path (Split-Path -Parent $PSScriptRoot) '.toolchain'))
    $leaf = [IO.Path]::GetFileName($Stage)
    if (!$IsWindows -or ![IO.Path]::IsPathFullyQualified($Stage) -or
        ![IO.Path]::IsPathFullyQualified($Destination) -or $leaf -cnotmatch '\Astage-[0-9a-f]{32}\z' -or
        !$Stage.Equals([IO.Path]::Combine($root, 'cache', 'llvm', $leaf), [StringComparison]::Ordinal) -or
        !$Destination.Equals([IO.Path]::Combine($root, 'llvm'), [StringComparison]::Ordinal)) {
        throw 'Unexpected LLVM publication paths.'
    }

    $delays = 100, 200, 400
    for ($attempt = 0; ; $attempt++) {
        for ($dir = [IO.DirectoryInfo]::new($Stage); $dir; $dir = $dir.Parent) {
            if (!$dir.Exists -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                throw "Missing or redirected LLVM directory: $dir"
            }
        }
        if (Test-Path -LiteralPath $Destination) { throw "LLVM destination already exists: $Destination" }
        Assert-LlvmTree $Stage
        # Only the non-replacing directory rename can be retried. Validation
        # errors always stop publication, including after a wait.
        try { [IO.Directory]::Move($Stage, $Destination); return }
        catch {
            $hr = $_.Exception.GetBaseException().HResult
            if ($hr -notin 0x80070005, 0x80070020, 0x80070021 -or
                $attempt -ge $delays.Count -or (Test-Path -LiteralPath $Destination)) { throw }
            Write-Verbose "LLVM directory move failed with Windows error $($hr -band 0xffff). Retrying in $($delays[$attempt]) ms."
            Start-Sleep -Milliseconds $delays[$attempt]
        }
    }
}

function Install-Llvm {
    $null = New-Item -ItemType Directory -Path $cache -Force
    $stage = Join-Path $cache ('stage-' + [guid]::NewGuid().ToString('N'))
    if ($SourceRoot) {
        Copy-LlvmSubset (Resolve-Path -LiteralPath $SourceRoot).Path $stage
    } elseif (Test-Path -LiteralPath $bundle) {
        if (Test-Path -LiteralPath "$bundle.sha256") {
            Assert-LlvmHash $bundle (Get-Content -LiteralPath "$bundle.sha256" -Raw).Trim()
        }
        [IO.Compression.ZipFile]::ExtractToDirectory($bundle, $stage)
    } else {
        $asset = $lock.packages | Where-Object { Test-Path -LiteralPath (Join-Path $cache $_.name) } |
            Select-Object -First 1
        if (!$asset) {
            if (!$online) { throw "No LLVM cache at $cache. Provide -SourceRoot or use -Download." }
            $asset = $lock.packages[0]
            Save-LlvmAsset (Join-Path $cache $asset.name) $asset
        }
        $archive = Join-Path $cache $asset.name
        Assert-LlvmHash $archive $asset.sha256
        $unpacked = Join-Path $cache ('official-' + [guid]::NewGuid().ToString('N'))
        $null = New-Item -ItemType Directory -Path $unpacked
        # Extract matching binaries and hard-link targets together. Never run
        # an installer or add any executable to the global PATH.
        $aliases = @('clang++.exe','clang-cpp.exe','lld.exe','ld.lld.exe','ld64.lld.exe',
            'wasm-ld.exe','llvm-ar.exe','llvm-ranlib.exe','llvm-dlltool.exe','llvm-windres.exe')
        $patterns = foreach ($name in @($lock.binaries.Keys) + $aliases) { "*/bin/$name" }
        $patterns += "*/$($lock.resources.path)"
        & "$env:SystemRoot\System32\tar.exe" -xf $archive -C $unpacked --strip-components 1 @patterns
        if ($LASTEXITCODE) { throw "Unable to extract $archive with Windows tar.exe." }
        Copy-LlvmSubset $unpacked $stage
    }
    Publish-LlvmStage $stage $install
}

function Invoke-LlvmCheck([string] $File, [string[]] $Arguments) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory = $scratch
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.Environment.Clear()
    $info.Environment['SystemRoot'] = $env:SystemRoot
    $info.Environment['WINDIR'] = $env:SystemRoot
    $info.Environment['PATH'] = "$bin;$env:SystemRoot\System32"
    $info.Environment['TEMP'] = $scratch
    $info.Environment['TMP'] = $scratch
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        $child.WaitForExit()
        $text = $stdout.GetAwaiter().GetResult() + $stderr.GetAwaiter().GetResult()
        if ($child.ExitCode -ne 0) { throw "$File failed with $($child.ExitCode). $text" }
        return $text.Trim()
    } finally { $child.Dispose() }
}

function Test-LlvmTools {
    $scratch = Join-Path $cache ('probe-' + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path $scratch
    $bin = Join-Path $install 'bin'
    $resource = Join-Path $install $lock.resources.path
    $clang = Invoke-LlvmCheck "$bin\clang-cl.exe" @('--version')
    $lld = Invoke-LlvmCheck "$bin\lld-link.exe" @('--version')
    if (!$clang.Contains($lock.version) -or !$lld.Contains($lock.version) -or
        !$clang.Contains($lock.revision) -or !$lld.Contains($lock.revision) -or
        !$clang.Contains($lock.target)) { throw 'LLVM version, revision or target mismatch.' }
    $actual = Invoke-LlvmCheck "$bin\clang.exe" @('-print-resource-dir')
    if ([IO.Path]::GetFullPath($actual) -ne [IO.Path]::GetFullPath($resource)) {
        throw "Unexpected Clang resource directory $actual"
    }
    @'
#include <stddef.h>
#include <stdint.h>
int probe(size_t width) { return sizeof(uintptr_t) == width && width == 8 ? 0 : 1; }
'@ | Set-Content -LiteralPath "$scratch\lib.c" -Encoding ascii
    @'
#include <stddef.h>
int probe(size_t);
int entry(void) { return probe(sizeof(void *)); }
'@ | Set-Content -LiteralPath "$scratch\main.c" -Encoding ascii
    @'
#define RESOURCE_ID 101
RESOURCE_ID RCDATA { 1, 2, 3 }
'@ | Set-Content -LiteralPath "$scratch\app.rc" -Encoding ascii
    $null = Invoke-LlvmCheck "$bin\clang-cl.exe" @('/nologo','/c','/X','/GS-','/Zl','/clang:-ffreestanding',
        "/imsvc$resource\include",'lib.c','main.c')
    $null = Invoke-LlvmCheck "$bin\llvm-lib.exe" @('/nologo','/out:probe.lib','lib.obj')
    $null = Invoke-LlvmCheck "$bin\llvm-rc.exe" @('/FO','app.res','app.rc')
    $null = Invoke-LlvmCheck "$bin\lld-link.exe" @('/nologo','/nodefaultlib','/entry:entry','/subsystem:console',
        '/out:probe.exe','main.obj','probe.lib','app.res')
    $null = Invoke-LlvmCheck "$scratch\probe.exe" @()
    Write-Host "LLVM isolated compile, library, resource, link and execution passed in $scratch"
}

if (!(Test-Path -LiteralPath $install) -and !$VerifyOnly) { Install-Llvm }
Assert-LlvmTree $install
if (!$VerifyOnly -and !(Test-Path -LiteralPath $bundle)) {
    $null = New-Item -ItemType Directory -Path $cache -Force
    $part = Join-Path $cache ([guid]::NewGuid().ToString('N') + '.part')
    [IO.Compression.ZipFile]::CreateFromDirectory($install, $part, [IO.Compression.CompressionLevel]::Fastest, $false)
    [IO.File]::Move($part, $bundle)
    (Get-FileHash -LiteralPath $bundle).Hash | Set-Content -LiteralPath "$bundle.sha256" -Encoding ascii
}
Write-Host "LLVM $($lock.version) $($lock.target) verified at $install"
if ($Test) { Test-LlvmTools }
