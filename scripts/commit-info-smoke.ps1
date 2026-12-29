#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
 'details','event=1,commit-info-ready','expect=parent-diff-0','expect=parent-diff-1','expect=commit-tree',
 'details-relations','expect=graph-compare','graph-close','expect=parent-diff-1',
 'parent-diff-1','event=1,compare-snapshots','expect=leave-compare','swap','leave-compare',
 'right=commit-1','commit-info','event=2,commit-info-ready','commit-2','event=3,commit-info-ready',
 'show-commit-files','expect=rail-files','expect=file-0','details','event=4,commit-info-ready','key=27','expect=rail-files'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample mergeinfo -Steps $steps -ReportDirectory -NoCapture
if ((git.exe -C "$dir\main" rev-list -1 --parents HEAD).Split(' ').Length -ne 3 -or $LASTEXITCODE) {throw 'Wrong merge history'}
if ((git.exe -C "$dir\main" status --porcelain) -or (git.exe -C "$dir\feature" status --porcelain)){throw 'Changed checkout'}
Write-Host "PASS $($steps.Count) private desktop steps for parent selection, full details and Diff navigation"