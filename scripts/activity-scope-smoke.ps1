#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
# A branch creation in the primary checkout shares object data with a
# detached sibling. Its request and notification must stay with tab 0.
$steps=@(
    'right=commit-1','commit-branch','text=private-scope/name','plan-preview','plan-confirm',
    'event=1,write-ok','event=2,history-complete','activity-open','activity-messages',
    'expect=activity-row-0','activity-tab','expect=activity-row-0','expect=activity-group',
    'size=914x654','activity-group','expect=activity-row-1','activity-messages','expect=activity-row-0',
    'absent=activity-row-1','key=71','expect=activity-group','key=27',
    'side-group-0','double=wt-1','event=3,history-complete','activity-open','activity-messages','expect=activity-row-0',
    'key=84','absent=activity-row-0','activity-all','expect=activity-row-0','expect=activity-group',
    'activity-group','expect=activity-row-0','activity-group','activity-messages','absent=activity-row-0',
    'activity-tab','expect=activity-row-0','activity-close',
    'tab-0','activity-open','activity-messages','activity-tab','expect=activity-row-0',
    'activity-group','expect=activity-row-1','activity-clear','absent=activity-row-0','activity-close'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample tabset -Steps $steps -NoCapture -ReportDirectory
$events=Get-Content "$dir\events.tsv" -Raw
if ($events -notmatch 'activity-limit tab=true request=true count=([2-9]|\d{2,})' -or
    $events -notmatch 'activity-limit tab=true request=false count=0' -or
    $events -notmatch 'activity-limit tab=false request=false count=1') {throw "Missing per-tab request isolation in $dir"}
if ($events.Contains('private-scope') -or $events.Contains($dir) -or $events.Contains('ui@example.invalid')) {throw 'Private arguments in session diagnostics'}
if ((Get-Content "$dir\data\session.json" -Raw) -match 'activity-limit|private-scope|git rev-parse') {throw 'Activity data persisted in preferences'}
if ((git.exe -C "$dir\main" rev-parse --verify 'refs/heads/private-scope/name') -ne
    (git.exe -C "$dir\main" rev-parse --verify 'HEAD~1')) {throw 'Wrong branch from operation fixture'}
foreach ($repo in 'main','feature') {
    if ((git.exe -C "$dir\$repo" status --porcelain) -or $LASTEXITCODE) {throw "Unexpected changes to $repo"}
}
Write-Host "PASS $($steps.Count) request grouping, notifications, keyboard filters, isolated worktrees and clearing steps"
