#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
 'right=commit-1','key=35','key=27','absent=commit-pick',
 'right=commit-1','commit-browse','expect=revision-tab-log','key=27',
 'right=commit-1','commit-head','event=1,compare-snapshots','swap','leave-compare',
 'right=commit-1','commit-worktree','expect=source-new','plan-cancel',
 'right=commit-1','commit-branch','text=topic/new','plan-preview','plan-confirm','event=1,write-ok','event=2,history-complete',
 'right=commit-1','commit-tag','text=topic-annotated','key=9','text=来自历史列表的标签','plan-preview',
 'plan-confirm','event=2,write-ok','event=3,history-complete',
 'right=commit-1','commit-pick','plan-confirm','event=3,write-ok','event=4,history-complete',
 'right=commit-0','commit-revert','plan-confirm','event=4,write-ok','event=5,history-complete'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample topic -Steps $steps -ReportDirectory -NoCapture
$root="$dir\main"
if ((git.exe -C $root branch --show-current) -cne 'main') {throw 'Changed branch'}
$oid=git.exe -C $root rev-parse spare
if (!$oid -or $oid -ne (git.exe -C $root rev-parse topic/new)) {throw 'Wrong branch target'}
if ($oid -ne (git.exe -C $root rev-parse 'topic-annotated^{commit}') -or
    (git.exe -C $root cat-file -t topic-annotated) -ne 'tag') { throw 'Wrong annotated tag' }
if ((git.exe -C $root show -s --format=%s HEAD~1) -ne 'Topic change') {throw 'Missing cherry-pick'}
if ((git.exe -C $root show 'HEAD~1:main.rs') -ne 'fn main() { topic(); }') {throw 'Cherry pick did not change file'}
if ((git.exe -C $root rev-parse 'HEAD^{tree}') -ne (git.exe -C $root rev-parse 'HEAD~2^{tree}')) {throw 'Revert did not restore original tree'}
if ((git.exe -C $root status --porcelain) -or (git.exe -C "$dir\feature" status --porcelain)) {throw 'Changed checkout'}
Write-Host "PASS $($steps.Count) private desktop steps for history actions"