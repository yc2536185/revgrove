#Requires -Version 7.2
# Run explicitly on a local volume that allows long paths. This opens real
# Explorer windows. The fixture uses no existing worktrees or user profiles.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $RustExe,
    [Parameter(Mandatory)] [ValidatePattern('^[A-Fa-f0-9]{64}$')] [string] $ExpectedSHA256
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or ![Environment]::UserInteractive) {throw 'Interactive Windows required'}
if ((Get-FileHash -LiteralPath $RustExe).Hash -ne $ExpectedSHA256) { throw 'Unexpected executable' }
. "$PSScriptRoot\checkout-probe.ps1" -Suite explorer-long -RustExe $RustExe -TimeoutSeconds 30
. "$PSScriptRoot\explorer-observer.ps1"
$nested = Join-Path ('源码 目录'*24) ('工作树 与记录'*17)
$directory = Join-Path $repo $nested
$leaf = '文件 100%, &.txt'
$file = Join-Path $directory $leaf
$results = [Collections.Generic.List[object]]::new()
$report.LongPaths = $results

function Confirm-LongLocation([string] $Action, [string] $Directory, [switch] $FileSelection) {
    $options = @{Directory=$directory;TimeoutSeconds=12}
    if ($FileSelection) { $options.SelectedPath=$file }
    $obs = New-SgExplorerObservation -Root $sample
    $entry = [ordered]@{Action=$Action;Expected=$directory;Length=$directory.Length;Evidence=$null;Cleanup=$null}
    $results.Add($entry)
    try {
        $eventName = if ($FileSelection) {'explorer-file-accepted'} else {'explorer-folder-accepted'}
        Invoke-CheckoutClick $Action
        Wait-CheckoutCondition "$Action accepted or refused" {
            (Get-CheckoutCount $eventName) -gt 0 -or
                ([RevGroveProbe]::ReadRecords($events) -match '\texplorer-(failed|item-rejected)')
        }
        $entry.Evidence = Wait-SgExplorerResult -Observation $obs @options
        if ((Get-CheckoutCount $eventName) -ne 1) {throw "Application failed $Action"}
    } finally {
        $entry.Cleanup = Close-SgExplorerWindows -Observation $obs
    }
}

try {
    if ($report.SHA256 -ne $ExpectedSHA256 -or $directory.Length -lt 261) {throw 'Wrong executable or short fixture'}
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','core.longpaths','true')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Long path')
    $null=Invoke-CheckoutGit @('config','--local','user.email','long@example.invalid')
    $null=[IO.Directory]::CreateDirectory($directory)
    [IO.File]::WriteAllText($file,'seed')
    $null=Invoke-CheckoutGit @('add','--',"$nested\$leaf")
    $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m','initial')
    [IO.File]::WriteAllText($file,'changed')
    $start = New-CheckoutProcess $exe
    # Keep settings out of the checkout, using a second directory of similar depth.
    $longProfile = Join-Path $sample '独立 会话' $nested
    $null = [IO.Directory]::CreateDirectory($longProfile)
    [IO.File]::WriteAllText("$longProfile\session.json",'{"schema":2,"choices":{"windows_explorer":true}}')
    $start.Environment['REVGROVE_DATA_DIR']=$longProfile
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $probe.Start($start,$repo)
    Wait-CheckoutCondition 'repository opened' { (Get-CheckoutCount 'history-complete') -ge 1 }
    Invoke-CheckoutClick 'preferences'
    Invoke-CheckoutClick 'programs-page'
    Wait-CheckoutCondition 'Windows Explorer selected in the long-path profile' { Get-CheckoutRegion 'manager-windows-selected' }
    Invoke-CheckoutClick 'workspace-page'
    Wait-CheckoutCondition 'workspace settings visible' { Get-CheckoutRegion 'pref-3' }
    if (!(Get-CheckoutRegion 'pref-location')) {
        $box = Get-CheckoutRegion 'pref-3'
        $null=$probe.WheelAt($box[0],$box[1],-5)
    }
    Confirm-LongLocation 'pref-location' $longProfile
    Invoke-CheckoutClick 'prefs-close'
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick 'file-0' -Secondary
    Confirm-LongLocation 'file-reveal' $directory -FileSelection
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'changed' 'file contents unchanged'
    $report.Passed=$true
} finally {
    Stop-CheckoutWindow
    $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
if (!$report.Passed) { throw 'Long-path fixture did not exit cleanly' }
Write-Host "PASS real Explorer long folder and file selection for $($report.SHA256)"
