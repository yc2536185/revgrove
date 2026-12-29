#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@('event=1,dispatch-ready','launch=feature','event=1,dispatch-open','event=2,history-complete','expect=tab-1',
    'launch=activate','event=2,dispatch-open','absent=tab-2','add-worktree','launch=sibling-2','wait=450','absent=tab-2',
    'plan-cancel','event=3,dispatch-open','event=3,history-complete','expect=tab-2',
    'launch=readonly','launch=separate','launch=main','event=4,dispatch-open','absent=tab-3')
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample tabset -Steps $steps -ReportDirectory -NoCapture
$state=Get-Content -Raw "$dir\data\session.json"|ConvertFrom-Json
if ($state.library.spaces[0].tabs.Count -ne 3 -or $state.library.spaces[0].selected -ne 0) {throw 'Wrong tab count or lost primary selection'}
if (@(Get-Content "$dir\events.tsv" | Where-Object {$_ -match '\tdispatch-open$'}).Count -ne 4) {throw 'Duplicate or missing activation'}
$messages=@(Get-ChildItem -LiteralPath "$dir\data\windows" -File|Where-Object {$_.Name -ne 'owner.lock'})
if ($messages.Count -gt 0) {throw 'Request files left behind after clean exit'}
foreach ($path in 'main','feature','sibling-2','sibling-3') {
    if ((git.exe -C "$dir\$path" status --porcelain) -or $LASTEXITCODE) {throw "Unexpected edits to $path"}
}
Write-Host "PASS $($steps.Count) desktop steps, six secondary processes, queued opens and profile isolation"