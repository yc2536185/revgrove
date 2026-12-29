#Requires -Version 7.2
<#
Seed a fresh checkout from a trusted local RevGrove tool cache.
Only approved archives and index records for Cargo.lock are read. An installed
toolchain, user settings, Git configuration and Cargo credentials are not seed
inputs. All installation and integrity checks remain in setup.ps1 -Offline.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $SourceToolchain,
    [switch] $CheckOnly
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or ![Environment]::Is64BitProcess) {throw 'Requires 64-bit PowerShell on Windows'}
$project=Split-Path -Parent $PSScriptRoot
$dest=Join-Path $project '.toolchain'
$source=(Resolve-Path -LiteralPath $SourceToolchain).ProviderPath.TrimEnd('\')
if (!$CheckOnly -and (Test-Path -LiteralPath $dest)) {throw 'Destination .toolchain already exists. Use a new source directory or run setup.ps1 -Offline.'}
if (!(Test-Path -LiteralPath $source -PathType Container)) {throw 'SourceToolchain must name an existing project .toolchain directory'}
$tools=Get-Content -LiteralPath "$PSScriptRoot\tools.lock.json" -Raw|ConvertFrom-Json
$llvm=Get-Content -LiteralPath "$PSScriptRoot\llvm.lock.json" -Raw|ConvertFrom-Json
$sdk=Get-Content -LiteralPath "$PSScriptRoot\sdk.lock.json" -Raw|ConvertFrom-Json
$entries=[Collections.Generic.Dictionary[string,object]]::new([StringComparer]::OrdinalIgnoreCase)
$dirs=[Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
function Add-SgArchive([string]$Relative,[string]$Expected='', [switch]$Optional) {
    if ($Relative -match '(^|[\\/])\.\.?([\\/]|$)|:|^[\\/]') {throw 'Invalid cache path'}
    $item=[IO.Path]::GetFullPath((Join-Path $source $Relative))
    if (!$item.StartsWith($source+'\',[StringComparison]::OrdinalIgnoreCase)){throw 'Unexpected cache path'}
    if ($entries.ContainsKey($Relative)){return}
    if ($Optional -and ![IO.File]::Exists($item)){return}
    $file=Get-Item -LiteralPath $item -Force
    if ($file.PSIsContainer -or $file.Attributes -band [IO.FileAttributes]::ReparsePoint){throw "Not an archive file $Relative"}
    for ($parent=$file.Directory; $null -ne $parent -and $dirs.Add($parent.FullName); $parent=$parent.Parent){
        if ($parent.Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Cache directories must not be links'}
        if ($parent.FullName -eq $source) {break}
    }
    $hash=(Get-FileHash -Algorithm SHA256 -LiteralPath $item).Hash
    if ($Expected -and $hash -ne $Expected){throw "Invalid cached input $Relative"}
    $entries.Add($Relative,@{Path=$item;SHA256=$hash;Bytes=$file.Length})
}
Add-SgArchive 'cache\MinGit.zip' $tools.git.sha256
Add-SgArchive "cache\sdk\$($sdk.archive.name)" $sdk.archive.sha256
$llvmZip="cache\llvm\llvm-$($llvm.version)-$($llvm.target)-tools.zip"
Add-SgArchive "$llvmZip.sha256"
$zipHash=(Get-Content -LiteralPath (Join-Path $source "$llvmZip.sha256") -Raw).Trim()
if ($zipHash -notmatch '^[0-9a-f]{64}$'){throw 'Malformed LLVM archive digest'}
Add-SgArchive $llvmZip $zipHash
Add-SgArchive "cache\llvm\llvm-$($llvm.version)-LICENSE.TXT" $llvm.license.sha256
Add-SgArchive 'cache\rust\rustup-init.exe' $tools.rustup.sha256
$manifest="cache\rust\dist\channel-rust-$($tools.rust.version).toml"
Add-SgArchive $manifest $tools.rust.manifestSha256
$rustText=Get-Content -LiteralPath (Join-Path $source $manifest) -Raw
foreach ($pkg in 'cargo','rust-std','rustc','rustfmt-preview','clippy-preview') {
    $section=[regex]::Escape("[pkg.$pkg.target.$($tools.rust.host)]")
    $part=[regex]::Match($rustText,"(?ms)^$section\s*(.*?)(?=^\[|\z)").Groups[1].Value
    $xz=[regex]::Match($part,'(?m)^xz_url\s*=\s*"https://static\.rust-lang\.org/dist/(\d{4}-\d{2}-\d{2}/[A-Za-z0-9_.-]+\.tar\.xz)"').Groups[1].Value
    $hash=[regex]::Match($part,'(?m)^xz_hash\s*=\s*"([a-f0-9]{64})"').Groups[1].Value
    if (!$xz -or !$hash){throw "Missing $pkg in the pinned Rust manifest"}
    Add-SgArchive "cache\rust\dist\$xz" $hash
}

# Registry cache names are a property of the pinned Cargo client. Avoid
# copying an entire Cargo home or a second private registry. Packages for
# other targets may be absent. Locked offline fetch checks the target set.
$registry='index.crates.io-1949cf8c6b5b557f'
Add-SgArchive "cargo\registry\index\$registry\config.json"
$lock=Get-Content -LiteralPath "$project\Cargo.lock" -Raw
foreach ($block in ($lock -split '(?m)^\[\[package\]\]')) {
    if ($block -notmatch '(?m)^source = '){continue}
    if ($block -notmatch '(?m)^source = "registry\+https://github\.com/rust-lang/crates\.io-index"\s*$'){throw 'Only the default registry cache is supported'}
    $name=[regex]::Match($block,'(?m)^name = "([a-zA-Z0-9_-]+)"').Groups[1].Value
    $version=[regex]::Match($block,'(?m)^version = "([A-Za-z0-9+_.-]+)"').Groups[1].Value
    $hash=[regex]::Match($block,'(?m)^checksum = "([a-f0-9]{64})"').Groups[1].Value
    if (!$name -or !$version -or !$hash){throw 'Malformed Cargo.lock package'}
    $lower=$name.ToLowerInvariant()
    $prefix=switch ($lower.Length) {
        1 {'1'}
        2 {'2'}
        3 {'3\'+$lower.Substring(0,1)}
        default {$lower.Substring(0,2)+'\'+$lower.Substring(2,2)}
    }
    Add-SgArchive "cargo\registry\index\$registry\.cache\$prefix\$lower"
    Add-SgArchive "cargo\registry\cache\$registry\$name-$version.crate" $hash -Optional
}
$crates=@($entries.Keys|Where-Object { $_ -like '*.crate' }).Count
if (!$crates) {throw 'No locked Cargo archives found'}
$bytes=($entries.Values|ForEach-Object {$_.Bytes}|Measure-Object -Sum).Sum
Write-Host "Validated $($entries.Count) local inputs ($bytes bytes, $crates crate archives)"
if ($CheckOnly) {return}
# Stage next to the desired, absent destination. A competing initializer
# cannot have its files replaced. Retain an incomplete stage for inspection.
$stagingRoot=Join-Path $project '.local'
if ((Get-Item -LiteralPath $project -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {throw 'The project directory must not be a link'}
if (![IO.Directory]::Exists($stagingRoot)) {
    $null=[IO.Directory]::CreateDirectory($stagingRoot)
}
if ((Get-Item -LiteralPath $stagingRoot -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {throw 'The staging directory must not be a link'}
$stage=Join-Path $stagingRoot ('seed-'+[guid]::NewGuid().ToString('N'))
$null=New-Item -ItemType Directory -Path $stage
foreach ($relative in $entries.Keys) {
    $item=$entries[$relative]
    $out=[IO.Path]::GetFullPath((Join-Path $stage $relative))
    if (!$out.StartsWith($stage+'\',[StringComparison]::OrdinalIgnoreCase)){throw 'Unexpected seed destination'}
    $null=[IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($out))
    [IO.File]::Copy($item.Path,$out,$false)
    if ((Get-FileHash -LiteralPath $out).Hash -cne $item.SHA256) {throw "Cache copy changed $relative"}
}
if ((Resolve-Path -LiteralPath $stage).ProviderPath -cne $stage -or
    (Split-Path -Parent $stage) -cne $stagingRoot -or
    [IO.Path]::GetFullPath($dest) -cne (Join-Path (Resolve-Path -LiteralPath $project).ProviderPath '.toolchain') -or
    (Test-Path -LiteralPath $dest) -or
    ((Get-Item -LiteralPath $stage -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    ((Get-Item -LiteralPath $stagingRoot -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Unsafe seed staging directory'
}
[IO.Directory]::Move($stage,$dest)
& "$PSScriptRoot\setup.ps1" -Offline
