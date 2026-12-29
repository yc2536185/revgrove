#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
  'history-search','text=Initial UI fixture','event=1,history-filtered','expect=history-clear','expect=commit-1','absent=commit-0',
  'side-group-0','double=wt-1','event=2,history-complete','absent=history-clear','expect=commit-0',
  'side-group-0','double=wt-2','event=3,history-complete','event=1,tab-evicted','modify-primary',
  'side-group-0','double=wt-3','event=4,history-complete','event=2,tab-evicted',
  'tab-2','expect=commit-0','absent=history-clear','wait=600',
  'tab-0','event=1,tab-resumed','event=5,history-complete','expect=history-clear','expect=commit-1','absent=commit-0',
  'local','expect=file-0','expect=暂存文件','history','history-clear','expect=commit-0',
  'tab-1','event=2,tab-resumed','event=6,history-complete','absent=history-clear',
  'tree-manager','event=1,trees-ready','wait=1800','close-hub','wait=1000'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample tabset -Steps $steps -WarmTabs 2 -NoCapture -ReportDirectory
$events=[IO.File]::ReadAllLines("$dir\events.tsv")
if (@($events -match '\thistory-complete$').Count -ne 6 -or $events -match '\twatch-full$') {throw 'Redundant full reloads detected'}
if (@($events -match '\ttab-evicted$').Count -ne 4 -or @($events -match '\ttab-resumed$').Count -ne 2){throw 'Unexpected retention order'}
$data=Get-Content -Raw "$dir\data\session.json"|ConvertFrom-Json
if ($data.library.spaces[0].tabs.Count -ne 4 -or $data.warm_tabs -ne 2){throw 'Discarding cached data closed a tab or reset the budget'}
if ((git.exe -C "$dir\main" diff --name-only) -ne 'main.rs') {throw 'External edit lost'}
foreach ($path in 'feature','sibling-2','sibling-3') {
    if (git.exe -C "$dir\$path" status --porcelain) {throw "Changed sibling $path"}
}
Write-Host "PASS $($steps.Count) private desktop steps with four tabs, a two-tab cache, per-tab search and external edits"