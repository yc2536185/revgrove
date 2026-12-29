#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
 'overview','collect-linked-0','expect=check-path-2','scan-all','absent=library-save','scan-all','library-cancel','absent=library-1',
 'right=library-0','expect=check-path-2','catalog-group-field','text=并行任务','library-save','expect=library-3','absent=tab-1',
 'catalog-select','bulk-all','bulk-linked','expect=scan-all','absent=check-path-0','absent=library-save','library-cancel',
 'catalog-search','text=sibling-','absent=library-0','bulk-pin','view-1','expect=library-2','expect=library-3',
 'catalog-select','bulk-all','bulk-group','catalog-group-field','text=分支组','library-save',
 'view-0','catalog-search','key=27','expect=library-0','group-link-1','expect=library-2','expect=library-3','absent=library-0','absent=library-1',
 'catalog-select','bulk-all','bulk-open','event=1,bulk-open','expect=tab-2','absent=tab-3','event=2,history-complete',
 'overview','expect=library-2','catalog-select','library-2','bulk-open','expect=tab-2','absent=tab-3'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample tabset -Steps $steps -NoCapture -ReportDirectory
$session=Get-Content -Raw -LiteralPath "$dir\data\session.json" | ConvertFrom-Json
$w=$session.library.spaces[0]
if ($w.repos.Count -ne 4 -or $w.tabs.Count -ne 3 -or $w.selected -lt 1) {throw 'Unexpected checkout count or activation'}
if (@($w.tabs|Sort-Object -Unique).Count -ne 3) {throw 'Duplicate tab after opening the same selection twice'}
foreach($item in $w.repos){
    $leaf=Split-Path $item.path -Leaf
    $sibling=$leaf -like 'sibling-*'
    if ($item.pinned -ne $sibling -or ($item.group -eq '分支组') -ne $sibling) {throw "A batch change targeted the wrong row $leaf"}
    if ($leaf -eq 'feature' -and $item.group -cne '并行任务') {throw 'Lost prior group'}
    if ((git.exe -C $item.path status --porcelain) -or $LASTEXITCODE) {throw "Unexpected edits in $leaf"}
}
if (@(git.exe -C "$dir\main" worktree list --porcelain|Where-Object {$_ -like 'worktree *'}).Count -ne 4) {throw 'Changed physical worktrees'}
Write-Host "PASS $($steps.Count) steps for linked-tree discovery, cancelling, hidden selection, grouping and batch activation"