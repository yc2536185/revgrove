#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest

# The graph is a real three-node divergent history. A background Git read
# for any collapsed selection would have produced a diff-ready event.
$steps=@(
    'expect=history-focus','event=1,diff-ready','history-focus','expect=history-restore',
    'absent=diff-focus','absent=details','commit-2','commit-1','commit-2','expect=commit-2',
    'history-restore','event=2,diff-ready','expect=history-focus','details','event=1,commit-info-ready',
    'history-focus','expect=history-restore','commit-1','key=13','event=2,commit-info-ready',
    'expect=details','details','event=3,diff-ready','size=1550x870',
    'preferences','graph-page','history-horizontal','prefs-close','expect=timeline-divider',
    'key=112','text=收起或恢复历史详情','key=13','expect=history-restore',
    'absent=timeline-divider','commit-2','size=910x640','expect=history-restore','key=27',
    'event=4,diff-ready','expect=history-focus','absent=timeline-divider',
    'size=1550x870','expect=timeline-divider','history-focus','commit-1',
    'right=commit-1','commit-head','event=1,compare-snapshots','expect=leave-compare',
    'expect=timeline-divider','absent=history-restore','expect=compare-endpoint-b',
    'local','absent=history-focus','absent=history-restore','history','expect=history-focus'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample topic -Steps $steps -NoCapture -ReportDirectory
$records=[RevGroveProbe]::ReadRecords("$dir\events.tsv")
$collapsed=$false
$visits=0
$returns=0
foreach($row in $records) {
    $name=$row.Split([char]9)[1]
    switch($name){
        'history-detail-collapsed' {if($collapsed){throw 'Nested history collapse'};$collapsed=$true;$visits++}
        'history-detail-restored' {if(!$collapsed){throw 'Restore with no collapsed view'};$collapsed=$false;$returns++}
        'compare-snapshots' {$collapsed=$false}
        {$_ -in 'diff-ready','commit-info-ready'} {if ($collapsed){throw "Hidden detail was requested. See $dir"}}
        {$_ -match '^(write-|write-error|error )'} {throw "Unexpected operation $row"}
    }
}
if ($collapsed -or $visits -ne 4 -or $returns -ne 3){throw 'Incomplete graph focus transitions'}
$profile=Get-Content "$dir\data\session.json" -Raw|ConvertFrom-Json
if (!$profile.choices.horizontal_history) {throw 'Temporary expansion overwrote the layout preference'}
if ((git.exe -C "$dir\main" status --porcelain) -or $LASTEXITCODE) {throw 'Changed checkout'}
Write-Host "PASS $($steps.Count) graph-only preview, deferred reads, selected commit, compare and layout steps"
