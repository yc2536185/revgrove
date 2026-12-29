#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'size=1560x884','preferences','graph-page','history-horizontal','prefs-close','expect=timeline-divider',
    'drag=timeline-divider:rail-files','expect=timeline-divider',
    'size=930x650','absent=timeline-divider','expect=rail-patch','size=1560x884','expect=timeline-divider',
    'diff-focus','absent=timeline-divider','exit-zen','expect=timeline-divider','local','absent=timeline-divider',
    'history','expect=timeline-divider','size=1288x720','expect=timeline-divider','history-select','history-mark-all',
    'expect=history-mark-replay','expect=history-mark-mail','expect=history-mark-compare','history-mark-done',
    'history-columns','expect=history-options-close','history-options-close',
    'size=1170x725','absent=timeline-divider','toggle-sidebar','expect=timeline-divider',
    'toggle-sidebar','absent=timeline-divider','size=1560x884','expect=timeline-divider',
    'preferences','git-page','pref-path','text={privateGit}','pref-verify','event=1,git-configured','prefs-close',
    'restart-profile','event=2,history-complete','size=1560x884','expect=timeline-divider',
    'key=112','text=切换历史与详情左右布局','key=13','absent=timeline-divider',
    'key=112','text=切换历史与详情左右布局','key=13','expect=timeline-divider'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample topic -Steps $steps -NoCapture -ReportDirectory -RustExe $RustExe
function Get-TestLayout([int]$Step) {
    Get-Content -LiteralPath (Join-Path $dir ('{0:D2}.layout.json' -f $Step)) -Raw|ConvertFrom-Json -AsHashtable
}
function Test-HistoryColumn($Layout) {
    $middle=$Layout['timeline-divider']
    $history=$Layout['rail-history']
    $list=$Layout['file-0']
    $reader=$Layout['rail-patch']
    if (!$middle -or !$history -or !$list -or !$reader -or $middle[3] -lt 420 -or
        $history[0] -ge $middle[0] -or $list[0] -le $middle[0] -or $reader[0] -le $list[0] -or
        $history[3] -lt 350 -or $reader[3] -lt 310) {throw "Misplaced history, file or patch column in $dir"}
    return $middle[0]
}
$initial=Test-HistoryColumn (Get-TestLayout 6)
$dragged=Test-HistoryColumn (Get-TestLayout 8)
if ($dragged -le $initial+25) {throw "Timeline divider did not move from $initial to $dragged"}
foreach ($index in @(13,17,21,40,51,$steps.Count)) {
    $restored=Test-HistoryColumn (Get-TestLayout $index)
    if ([math]::Abs($restored-$dragged) -gt 2) { throw "Split changed on return at $index ($restored vs $dragged)" }
}
$small=Get-TestLayout 28
foreach ($control in 'history-mark-done','history-mark-mail','history-mark-compare','history-mark-replay') {
    $r=$small[$control]
    if (!$r -or $r[2] -lt 23 -or $r[0]+$r[2]/2 -gt $small['timeline-divider'][0]) { throw "Inaccessible action $control at $r" }
}
$profile=Get-Content -Raw -LiteralPath "$dir\data\session.json"|ConvertFrom-Json
if (!$profile.choices.horizontal_history -or $profile.choices.timeline_percent -le 43) {throw 'Incorrect saved history layout'}
if ((git.exe -C "$dir\main" status --porcelain) -or $LASTEXITCODE) {throw "Changed Git status in $dir"}
Write-Host "PASS $($steps.Count) two-column graph/Diff, drag, resize, focus, selection and session steps"
