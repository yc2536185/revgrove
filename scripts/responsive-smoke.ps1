#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
 'size=865x582','expect=history-search','expect=双栏','expect=diff-wrap','expect=local',
 'diff-focus','expect=exit-zen','absent=history-search','absent=rail-files','exit-zen',
 'toggle-sidebar','absent=local','expect=history-search','toggle-sidebar','expect=local',
 'toggle-files','absent=rail-files','toggle-files','expect=rail-files','local','expect=diff-cell-23',
 'diff-cell-23','expect=暂存选区','expect=提交已暂存的修改','diff-settings','expect=diff-cr','diff-settings',
 'diff-focus','key=27','expect=local','history','size=1500x950','expect=history-search','expect=双栏'
)
$wideStep=$steps.Count
# With a query, the clear button shares space with the input. Check both
# sides of toolbar breakpoints on a writable checkout (six extra captions).
$steps+=@('history-search-mode','已加载','text=zxq','expect=history-clear')
$queryStep=$steps.Count
$sizes=@(865,1016,1096,1166,1206,1320,1340,1450,1576)
$steps+=@($sizes|ForEach-Object { 'size={0}x780' -f $_ })
$steps+=@('size=1320x780','history-clear','absent=history-clear')
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $steps -ReportDirectory -NoCapture
function Get-LayoutAt([int]$Index){
    return Get-Content -Raw (Join-Path $dir ('{0:D2}.layout.json' -f $Index))|ConvertFrom-Json -AsHashtable
}
function Assert-Visible($Layout,[string]$Name,[int]$MinWidth){
    $b=$Layout[$Name]
    if (!$b -or $b[2] -lt $MinWidth -or $b[3] -lt 15) {throw "Clipped action $Name at $b"}
}
$small=Get-LayoutAt 2
Assert-Visible $small 'history-search' 62
Assert-Visible $small '双栏' 29
Assert-Visible $small 'diff-wrap' 47
Assert-Visible $small 'sync-push' 20
Assert-Visible $small 'patch-tools' 20
$local=Get-LayoutAt 24
Assert-Visible $local '暂存选区' 44
Assert-Visible $local '提交已暂存的修改' 26
Assert-Visible $local 'diff-focus' 17
$wide=Get-LayoutAt $wideStep
Assert-Visible $wide 'history-search' 150
if ($wide['rail-files'][0] -ne (Get-LayoutAt 0)['rail-files'][0]) {throw 'Window resizing changed saved pane widths'}
for ($i=0; $i -lt $sizes.Count; $i++) {
    $frame=Get-LayoutAt ($queryStep+$i+1)
    $minimum=if($sizes[$i] -lt 1100){62}else{90}
    Assert-Visible $frame 'history-search' $minimum
    Assert-Visible $frame 'history-clear' 20
    Assert-Visible $frame 'history-search-mode' 52
    Assert-Visible $frame 'sync-push' 20
    Assert-Visible $frame 'patch-tools' 20
    $field=$frame['history-search']
    $clear=$frame['history-clear']
    if ($field[0]+$field[2]/2 -gt $clear[0]-$clear[2]/2+1) {
        throw "Search overlaps clear at width $($sizes[$i])"
    }
}
Write-Host "PASS $($sizes.Count) toolbar widths with a live query, clear at 1320"
Write-Host "PASS $($steps.Count) desktop steps, compact/expanded layouts, panel toggles and Diff focus"
