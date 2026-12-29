#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
 'event=1,refs-filtered','side-group-1','event=2,refs-filtered','expect=ref-folder-2','absent=ref-folder-3',
 'ref-folder-2','event=3,refs-filtered','expect=ref-folder-3','absent=ref-0',
 'ref-folder-2','event=4,refs-filtered','absent=ref-folder-3','expect=ref-5100','side-filter','text=5099',
 'event=5,refs-filtered','expect=ref-5099','right=ref-5099','event=1,refs-ready','expect=ref-worktree','expect=hub-row-5099',
 'close-hub','side-clear','expect=ref-5101','expect=open-linked-5101','open-linked-5101',
 'event=2,history-complete','expect=tab-1','side-group-0','right=wt-0','event=1,trees-ready','expect=tree-open','absent=tree-remove','close-hub',
 'add-worktree','text={fixture}\created','source-local','key=9','text=5099','expect=tree-pick-5099','tree-pick-5099',
 'plan-preview','plan-confirm','event=1,write-ok','event=3,history-complete'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample references -Steps $steps -ReportDirectory -NoCapture
if (@(git.exe -C "$dir\main" for-each-ref '--format=%(refname)' refs/heads).Count -ne 5102) {throw 'Branches changed'}
if ((git.exe -C "$dir\main" branch --show-current) -cne 'main' -or (git.exe -C "$dir\feature" branch --show-current) -cne 'spare') {throw 'Unexpected checkout'}
if (git.exe -C "$dir\feature" status --porcelain) {throw 'Changed sibling'}
if (git.exe -C "$dir\main" status --porcelain) {throw 'Changed main'}
if ((git.exe -C "$dir\created" branch --show-current) -cne 'desk/tool/5099' -or (git.exe -C "$dir\created" status --porcelain)) {throw 'Filtered picker created an unexpected worktree'}
$state=Get-Content -Raw "$dir\data\session.json"|ConvertFrom-Json
if ($state.library.spaces[0].selected -ne 1) {throw 'Did not navigate to the linked checkout'}
Write-Host "PASS $($steps.Count) desktop steps across 5,102 local branches, nested groups, ref filtering, manager targeting and linked checkout navigation"
