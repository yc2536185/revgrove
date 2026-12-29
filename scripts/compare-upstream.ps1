#Requires -Version 7.2
<#
Map tracked v2026.26 source files to review areas without checking out or
modifying the reference repository. The inventory never infers feature parity.
#>
[CmdletBinding()]
param(
    [string] $Original=(Join-Path $PSScriptRoot '..\..\SourceGit'),
    [switch] $Detailed
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$root=Split-Path -Parent $PSScriptRoot
$expected='50d7101d461be04c6871f8fbe9a2ed53c7633689'
$tag='v2026.26'
$git=Join-Path $(if ($env:REVGROVE_TOOLCHAIN_ROOT){$env:REVGROVE_TOOLCHAIN_ROOT}else{Join-Path $root '.toolchain'}) 'git\cmd\git.exe'
if (!(Test-Path -LiteralPath $git)) {$git=(Get-Command git.exe -CommandType Application |Select-Object -First 1).Source}
$ref=& $git --no-optional-locks -C $Original rev-parse --verify "$tag^{commit}"
if ($LASTEXITCODE -or $ref -cne $expected) {throw 'The reference must contain the original v2026.26 tag'}
$paths=@(& $git --no-optional-locks -C $Original -c core.quotepath=false ls-tree -r --name-only $expected -- src)
if ($LASTEXITCODE -or !$paths.Count) {throw 'Cannot read the reference source inventory.'}
$map=Get-Content -Raw -LiteralPath "$PSScriptRoot\sourcegit-scope.json"|ConvertFrom-Json -AsHashtable
$owners=[Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
$assigned=[ordered]@{}
# Resolve every registered case, including optional installation fixtures.
# This only enumerates definitions. No test application is launched here.
$cases=@(& "$PSScriptRoot\window-matrix.ps1" -GitWithLfs checked -PreviousExe checked)
$checked=[Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
$labels=@($cases.Label)
$seen=[Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
foreach ($d in $map) {
    if ($assigned.Contains($d.id)) {throw "Duplicate domain $($d.id)"}
    $assigned[$d.id]=[Collections.Generic.List[string]]::new()
    foreach ($name in $d.original.Split(' ')) {
        if (!$owners.TryAdd($name,$d.id)) {throw "Multiple primary owners for $name"}
    }
    foreach ($case in $d.checks) {
        if ($case -cnotin $labels) { throw "Unknown scenario $case in $($d.id)" }
        $null=$checked.Add($case)
    }
    foreach ($entry in $d.rust.Split(' ')) {
        if (!(Test-Path -LiteralPath (Join-Path $root $entry))) {throw "Missing Rust review location $entry"}
    }
}
foreach ($case in $labels) {
    if (!$checked.Contains($case)) { throw "Windows case not mapped to any review domain: $case" }
}
foreach ($path in $paths) {
    $parts=$path.Split('/')
    if ($parts.Count -eq 2) { $id='D01' } # App, manifest and project
    elseif ($parts[1] -eq 'Resources') { $id='D03' }
    else {
        $stem=$parts[-1].Split('.')[0]
        if (!$owners.ContainsKey($stem)) {throw "Unmapped upstream location $path"}
        $id=$owners[$stem]
        $null=$seen.Add($stem)
    }
    $assigned[$id].Add($path)
}
if ($seen.Count -ne $owners.psbase.Count) {throw 'The inventory contains unknown upstream names'}
$areas=foreach($d in $map) {
    $files=$assigned[$d.id]
    if (!$files.Count) {throw "Empty review area $($d.id)"}
    $result=[ordered]@{Id=$d.id;Area=$d.domain;FileCount=$files.Count}
    if ($Detailed) {
        $result.Original=$files.ToArray()
        $result.RustLocations=$d.rust.Split(' ')
        $result.WindowsCases=@($d.checks)
    }
    [pscustomobject]$result
}
if (($areas|Measure-Object FileCount -Sum).Sum -ne $paths.Count) {throw 'Inventory count mismatch'}
[pscustomobject]@{
    Tag=$tag
    Commit=$expected
    Files=$paths.Count
    CommandFiles=@($paths|Where-Object {$_ -like 'src/Commands/*'}).Count
    ViewModelFiles=@($paths|Where-Object {$_ -like 'src/ViewModels/*'}).Count
    ViewFiles=@($paths|Where-Object {$_ -like 'src/Views/*'}).Count
    Domains=$areas.Count
    WindowsScenarios=$checked.Count
    NoDesktopCoverage=@($map|Where-Object {!$_.checks.Count}|ForEach-Object {$_.id})
    Areas=$areas
}
