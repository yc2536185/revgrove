#Requires -Version 7.2
# Reproduce the Windows comparison in a fresh private output directory.
# Use the release package and copies of trusted local programs only.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Bundle,
    [string]$PreviousExe,
    [string]$OriginalExe='SourceGit.exe',
    [string]$SourceRepo=(Join-Path $PSScriptRoot '..\..\SourceGit'),
    [switch]$CheckOnly
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or ![Environment]::Is64BitProcess){throw 'Requires 64-bit PowerShell on Windows'}
$root=Split-Path -Parent $PSScriptRoot
$bundlePath=(Resolve-Path -LiteralPath $Bundle).ProviderPath
$expanded=Join-Path (Split-Path $bundlePath) 'RevGrove-win-x64'
$current=Join-Path $expanded 'revgrove.exe'
. "$PSScriptRoot\release-baselines.ps1"
$upstream=(Resolve-Path -LiteralPath $OriginalExe).ProviderPath
$source=(Resolve-Path -LiteralPath $SourceRepo).ProviderPath
$package=& "$PSScriptRoot\verify-package.ps1" -Bundle $bundlePath -ExpandedRoot $expanded
if (!$package.Passed -or !$package.ExpandedChecked){throw 'Release package did not verify'}
$prior=Get-SgPreviousImage $package.Version $PreviousExe
$previous=$prior.Path
$head='50d7101d461be04c6871f8fbe9a2ed53c7633689'
if (!(Get-Item -LiteralPath $upstream).VersionInfo.ProductVersion.StartsWith("2026.26+$head")){
    throw 'Use the v2026.26 Windows reference executable'
}
$images=[ordered]@{
    Original=(Get-FileHash -LiteralPath $upstream).Hash
    PreviousRust=$prior.SHA256
    Rust=$package.ExeSha256
}
if (@($images.Values | Sort-Object -Unique).Count -ne 3) {throw 'Expected three distinct application builds'}
$old=[Environment]::GetEnvironmentVariables('Process')
. "$PSScriptRoot\acceptance-proof.ps1"
$lane=if (!$CheckOnly) {Enter-RgDesktopLane}
Push-Location -LiteralPath $root
try {
    . "$PSScriptRoot\env.ps1"
    $env:CARGO_NET_OFFLINE='true'
    $actual=git.exe --no-optional-locks -C $source rev-parse HEAD
    if ($LASTEXITCODE -or $actual -cne $head){throw 'Reference source checkout does not match v2026.26'}
    if ($CheckOnly) {
        [pscustomobject]@{Version=$package.Version; PreviousVersion=$prior.Version; Images=$images; ReferenceCommit=$head}
        return
    }
    $folder=Join-Path $root ('.local\comparison\'+[guid]::NewGuid().ToString('N'))
    $null=New-Item -ItemType Directory -Path $folder
    Write-Host "Comparison $folder"
    $runs=[ordered]@{}
    $record=[ordered]@{Version=$package.Version;Images=$images;Started=(Get-Date).ToString('o');Runs=$runs;Passed=$false}
    $manifest=Join-Path $folder 'comparison.json'
    function Save-Comparison {
        $record|ConvertTo-Json -Depth 9|Set-Content -LiteralPath $manifest -Encoding utf8NoBOM
    }
    function Invoke-BenchmarkStep([string]$Name,[string]$ScriptName,[hashtable]$Options) {
        $log=Join-Path $folder "$Name.log"
        $start=Get-Date
        Write-Host "Measuring $Name"
        & "$PSScriptRoot\$ScriptName.ps1" @Options *> $log
        $artifacts=@(Get-Content -LiteralPath $log | Where-Object { $_.StartsWith('Artifacts ') })
        if ($artifacts.Count -ne 1) {throw "Missing or ambiguous evidence in $log"}
        $dir=(Resolve-Path -LiteralPath ($artifacts[0].Substring(10).Trim())).ProviderPath
        if (!(Test-Path -LiteralPath $dir -PathType Container) -or
            !$dir.StartsWith("$root\.local\",[StringComparison]::OrdinalIgnoreCase) -or
            (Split-Path $dir -Leaf) -cnotmatch '^[0-9a-f]{32}$') {throw 'Unexpected measurement output'}
        $runs[$Name]=[ordered]@{Folder=$dir;Seconds=[math]::Round(((Get-Date)-$start).TotalSeconds,3)}
        Save-Comparison
        return $dir
    }
    Save-Comparison
    $launch=@{
        App='Both';RustExe=$current;PreviousRustExe=$previous;OriginalExe=$upstream;SourceRepo=$source
        Runs=6;SettleMs=4000
    }
    $catalog=@{RustExe=$current;BaselineExe=$previous;Samples=9;SwitchSamples=12}
    $launchRuns=@(
        Invoke-BenchmarkStep 'launch-a' 'baseline' $launch
        Invoke-BenchmarkStep 'launch-b' 'baseline' $launch
    )
    $workspaceRuns=@(
        Invoke-BenchmarkStep 'workspace-a' 'workspace-scale-smoke' $catalog
        Invoke-BenchmarkStep 'workspace-b' 'workspace-scale-smoke' ($catalog+@{CurrentFirst=$true})
    )
    $wheelRuns=@(
        Invoke-BenchmarkStep 'wheel-a-before' 'ui-stress' @{RustExe=$previous;Cycles=6}
        Invoke-BenchmarkStep 'wheel-a-after' 'ui-stress' @{RustExe=$current;Cycles=6}
        Invoke-BenchmarkStep 'wheel-b-after' 'ui-stress' @{RustExe=$current;Cycles=6}
        Invoke-BenchmarkStep 'wheel-b-before' 'ui-stress' @{RustExe=$previous;Cycles=6}
    )
    $multi=Invoke-BenchmarkStep 'multi' 'multi-repo' @{Runs=3}
    $output=Join-Path $folder "performance-$($package.Version).json"
    $result=& "$PSScriptRoot\performance-report.ps1" -Bundle $bundlePath -PreviousExe $previous -OriginalExe $upstream -LaunchRuns $launchRuns -WorkspaceRuns $workspaceRuns -WheelRuns $wheelRuns -MultiRepo $multi -Output $output
    foreach ($key in $images.Keys) {
        if ($result.Images[$key] -cne $images[$key]) {throw "Program changed during comparison: $key"}
    }
    $record.Passed=$true
    $record.Finished=(Get-Date).ToString('o')
    Save-Comparison
    [pscustomobject]@{Output=$output;SHA256=(Get-FileHash -LiteralPath $output).Hash;Metrics=$result.Metrics.Count;Images=$images}
} finally {
    Pop-Location
    Exit-RgDesktopLane $lane
    foreach ($key in [Environment]::GetEnvironmentVariables().Keys) {
        if (!$old.Contains($key)){[Environment]::SetEnvironmentVariable($key,[NullString]::Value,'Process')}
    }
    foreach ($key in $old.Keys) {[Environment]::SetEnvironmentVariable($key,$old[$key],'Process')}
}
