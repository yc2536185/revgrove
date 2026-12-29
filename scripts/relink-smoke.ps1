#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
  'overview','expect=library-1','edit-item-1','relink-entry',
  'text={fixture}\main','library-save','event=1,relink-rejected',
  'text={fixture}\feature\空目录','library-save','event=2,relink-rejected',
  'text={fixture}\feature','library-save','event=1,relink-reviewed','key=13',
  'expect=library-cancel','move-relink-target','library-save','event=3,relink-rejected',
  'library-save','event=2,relink-reviewed','library-cancel','edit-item-1','relink-entry',
  'text={fixture}\feature','library-save','event=3,relink-reviewed','library-save','event=1,relink-complete',
  'expect=library-1','library-1','event=2,history-complete','expect=tab-1','absent=tab-2'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample relocate -Steps $steps -NoCapture -ReportDirectory
$data=Get-Content -LiteralPath "$dir\data\session.json" -Raw|ConvertFrom-Json
$active=$data.library.spaces[0]
$other=$data.library.spaces[1]
if ($active.repos.Count -ne 2 -or $active.tabs.Count -ne 2 -or $active.selected -ne 1 -or
    $active.repos[1].alias -cne '已移动项目' -or $active.repos[1].bookmark -ne 5 -or !$active.repos[1].pinned -or
    $active.repos[1].group -cne '工作 / 开发' -or [IO.Path]::GetFullPath($active.repos[1].path) -ine "$dir\feature" -or
    [IO.Path]::GetFullPath($active.tabs[1]) -ine "$dir\feature" -or [IO.Path]::GetFullPath($other.tabs[0]) -ine "$dir\迁移前 目录" -or
    [IO.Path]::GetFullPath($other.repos[0].path) -ine "$dir\迁移前 目录") { throw 'Unexpected workspace metadata' }
if ((Test-Path -LiteralPath "$dir\迁移前 目录") -or !(Test-Path -LiteralPath "$dir\feature\空目录") -or
    (git.exe -C "$dir\main" status --porcelain) -or (git.exe -C "$dir\feature" status --porcelain) -or
    (git.exe -C "$dir\feature" rev-parse HEAD) -cne (git.exe -C "$dir\main" rev-parse HEAD) -or
    @(git.exe -C "$dir\main" worktree list --porcelain|Where-Object {$_ -like 'worktree *'}).Count -ne 2) {throw 'Unexpected filesystem or checkout change'}
if ([IO.File]::ReadAllText("$dir\events.tsv") -match '\t(write-|plan-confirmed)'){throw 'Unexpected write operation'}
Write-Host "PASS $($steps.Count) relink steps with duplicate and non-root rejection, stale HEAD and isolated alias preservation"
