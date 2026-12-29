#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'preferences','workspace-page','summary-manual','git-page','pref-path','text={privateGit}','pref-verify',
    'event=1,git-configured','prefs-close','overview','expect=summary-halted','expect=library-0','view-3',
    'wait=450','expect=summary-halted','absent=library-0','resume-checks','event=1,summary-resume',
    'expect=summary-complete','expect=library-0','tab-0','restart-profile','event=2,history-complete',
    'overview','expect=summary-halted','key=116','event=1,summary-refresh','expect=summary-complete',
    'tab-0','overview','expect=summary-halted','preferences','workspace-page','summary-auto','prefs-close',
    'expect=summary-complete','expect=library-0'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -NoCapture -Steps $steps -ReportDirectory
$profile=Get-Content "$dir\data\session.json" -Raw|ConvertFrom-Json
if ($profile.choices.manual_summary) {throw "Automatic checks not restored in $dir"}
if ((Get-Content "$dir\events.tsv" -Raw) -match '\twrite-') {throw 'Unexpected Git writes'}
Write-Host "PASS $($steps.Count) manual-only dashboard, status filter, explicit refresh and restart checks"
