#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
$steps=@(
 'tree-manager','event=1,trees-ready','hub-row-1','tree-compare','event=1,compare-snapshots','leave-compare',
 'add-worktree','text={fixture}\zz-topic','key=9','text=topic/worktree','plan-preview','expect=plan-confirm','plan-confirm','event=1,write-ok',
 'tree-manager','event=2,trees-ready','hub-row-2','tree-lock','text=测试锁','plan-preview','plan-confirm','event=2,write-ok',
 'tree-manager','event=3,trees-ready','hub-row-2','expect=tree-unlock','absent=tree-remove','tree-unlock','plan-confirm','event=3,write-ok',
 'tree-manager','event=4,trees-ready','hub-row-2','tree-move','text={fixture}\zz-renamed','plan-preview','plan-confirm','event=4,write-ok',
 'tree-manager','event=5,trees-ready','hub-row-2','tree-remove','plan-cancel','expect=tree-open',
 'tree-remove','plan-confirm','event=5,write-ok','event=6,history-complete','wait=500'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample workflow -Steps $steps -ReportDirectory -NoCapture
$root="$dir\main"
$traces=Get-Content (Join-Path $dir 'events.tsv')
if (@($traces -match '\twrite-ok').Count -ne 5 -or $traces -match '\twrite-error') {throw 'Write count mismatch'}
if ((Test-Path "$dir\zz-topic") -or (Test-Path "$dir\zz-renamed")) {throw 'Moved checkout remains after removal'}
$trees=@(git.exe -C $root worktree list --porcelain |Where-Object {$_ -like 'worktree *'})
if ($LASTEXITCODE -or $trees.Count -ne 2 -or !(Test-Path "$dir\feature\.git")) {throw 'Unexpected change to sibling checkout'}
$main=git.exe -C $root rev-parse HEAD
$branch=git.exe -C $root rev-parse refs/heads/topic/worktree
if ($LASTEXITCODE -or !$main -or $main -ne $branch -or (git.exe -C $root status --porcelain)) {throw 'Branch lost or main checkout changed'}
$session=Get-Content -Raw "$dir\data\session.json" | ConvertFrom-Json
if ($session.library.spaces[0].repos.path -match 'zz-(topic|renamed)') {throw 'Catalog contains stale moved paths'}
Write-Host "PASS $($steps.Count) private desktop steps; compare, add, lock, unlock, move, cancel and remove"