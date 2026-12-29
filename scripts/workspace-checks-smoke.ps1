#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'overview','expect=summary-incomplete','expect=library-0','slide=library-rail:0:97',
    'reload-catalog','event=1,summary-refresh','pause-checks','event=1,summary-paused',
    'expect=summary-halted','absent=pause-checks','wait=650','expect=summary-halted',
    'resume-checks','event=1,summary-resume','wait-catalog','expect=summary-complete',
    'expect=retry-checks','view-3','expect=library-28','absent=library-4050',
    'view-6','expect=library-34','view-0','recover-catalog-entry','retry-checks',
    'event=1,summary-retry','wait-catalog','expect=summary-complete','view-3',
    'expect=library-28','expect=library-4050','absent=library-0',
    'view-0','catalog-search','text=recovered-entry','expect=library-4050','absent=library-28',
    'key=27','size=925x656','expect=reload-catalog','expect=retry-checks','expect=sort','tab-0','expect=history'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample checkqueue -RustExe $RustExe -Steps $steps -NoCapture -ReportDirectory
$profile=Get-Content -Raw "$dir\data\session.json"|ConvertFrom-Json
if ($profile.library.spaces[0].repos.Count -ne 4096) {throw "Catalog changed in $dir"}
foreach ($number in 28,4050) {
    if ((git.exe -C "$dir\样本-$('{0:D4}' -f $number)" status --porcelain) -notmatch '^\?\? ') {throw "Lost untracked entry $number"}
}
if ((git.exe -C "$dir\main" status --porcelain) -or $LASTEXITCODE) {throw 'Main checkout modified'}
$log=Get-Content "$dir\events.tsv" -Raw
if ($log -match '\twrite-' -or $log.Contains('recovered-entry') -or $log.Contains($dir)) {throw 'Unexpected write or path in diagnostic events'}
Write-Host "PASS $($steps.Count) steps with 4,096 entries, bounded visible jobs, pause/resume, failure-only retry and branch lookup"
