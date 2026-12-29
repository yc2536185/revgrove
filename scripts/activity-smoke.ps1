#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
# Do not write the desktop clipboard. The exact formatter is covered by
# activity::tests in the Rust binary, including error and cancelled records.
$steps=@(
    'activity-open','expect=activity-row-0','expect=activity-copy','key=35','key=36',
    'key=9','absent=activity-row-0','key=37','expect=activity-row-0','key=116','key=27',
    'absent=activity-close','right=commit-1','commit-branch','text=topic/PRIVATE_NAME',
    'plan-preview','plan-confirm','event=1,write-ok','event=2,history-complete',
    'expect=activity-dismiss','activity-dismiss','absent=activity-dismiss',
    'key=112','text=操作记录','key=13','expect=activity-close',
    'activity-messages','expect=activity-row-0','absent=activity-row-1','expect=activity-copy-current',
    'size=920x646','activity-slow','activity-issues','activity-all','expect=activity-row-0',
    'activity-clear','absent=activity-row-0','absent=activity-copy','activity-close',
    'absent=activity-messages','key=116','event=3,history-complete','activity-open',
    'expect=activity-row-0','activity-messages','absent=activity-row-0','key=27'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample tabset -Steps $steps -NoCapture -ReportDirectory
$log=[IO.File]::ReadAllText("$dir\events.tsv")
foreach ($pattern in @(
    'activity-open commands=[1-9]\d* notices=0',
    'activity-open commands=[1-9]\d* notices=1',
    'activity-filter Messages count=1','activity-filter Slow','activity-filter Issues','activity-clear running=0'
)) {
    if ($log -notmatch $pattern) {throw "Missing session event $pattern"}
}
if ($log.Contains('PRIVATE_NAME') -or $log.Contains($dir) -or $log.Contains('ui@example.invalid')) {throw 'A raw argument appeared in event telemetry'}
if ([regex]::Matches($log,'\thistory-complete\r?\n').Count -ne 3) {throw 'Unexpected refresh through modal keys'}
if ([regex]::Matches($log,'\twrite-ok\r?\n').Count -ne 1) {throw 'Unexpected number of Git edits'}
$profile=[IO.File]::ReadAllText("$dir\data\session.json")
if ($profile -match 'activity|PRIVATE_NAME|git rev-parse') {throw 'An in-memory event reached the profile'}
$oid=git.exe -C "$dir\main" rev-parse --verify 'HEAD~1'
if ($LASTEXITCODE -or !$oid) {throw 'Missing expected parent'}
$branch=git.exe -C "$dir\main" rev-parse --verify refs/heads/topic/PRIVATE_NAME
if ($LASTEXITCODE -or $branch -cne $oid -or (git.exe -C "$dir\main" status --porcelain) -or $LASTEXITCODE) {throw 'The temporary repository does not match the selected operation'}
Write-Host "PASS $($steps.Count) steps for session commands, notification and dismiss, keyboard navigation, modal isolation, filtering and clearing"
