#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'side-group-1','right=ref-1','event=1,refs-ready','publish-branch','expect=sync-manage-remotes','sync-cancel',
    'manage-tags','event=2,refs-ready','publish-tag','expect=sync-manage-remotes','sync-cancel',
    'preferences','legibility-page','font-15','contrast-on','prefs-close','size=904x650',
    'right=commit-1','expect=commit-rail','key=35','expect=copy-commit-message','key=36',
    'expect=commit-info','commit-publish','expect=sync-manage-remotes','sync-cancel','absent=sync-cancel'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample topic -RustExe $RustExe -Steps $steps -ReportDirectory -NoCapture
if ((git.exe -C "$dir\main" remote) -or $LASTEXITCODE) {throw 'Unexpected remote'}
if ((git.exe -C "$dir\main" status --porcelain) -or $LASTEXITCODE) {throw 'Local changes'}
if ((git.exe -C "$dir\main" branch --show-current) -cne 'main') { throw 'Unexpected checkout' }
Write-Host "PASS $($steps.Count) branch, tag and commit publication routes at high contrast without a configured remote"
