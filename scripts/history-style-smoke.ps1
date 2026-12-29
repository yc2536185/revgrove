#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'size=1540x1010','expect=graph-label-2','expect=graph-label-0',
    'expect=history-author-0','expect=author-time-0','absent=committer-time-0','expect=author-resize','absent=history-author-icon-0',
    'history-columns','column-author-icon','expect=history-author-icon-0','expect=history-author-name-0',
    'column-author-icon','absent=history-author-icon-1','column-author-icon','expect=history-author-icon-1',
    '作者','absent=history-author-0','absent=history-author-icon-0','作者','expect=history-author-name-1',
    'history-options-close','absent=history-options-close','drag=author-resize:author-time-header','absent=history-author-icon-2',
    'drag=author-resize:commit-0','expect=history-author-icon-2',
    'size=930x720','expect=history-select','expect=graph-relations','size=1540x1010',
    'history-columns','column-committer-time','history-options-close',
    'expect=committer-time-0','expect=author-time-header','expect=committer-time-header',
    'history-columns','日期','history-options-close','absent=author-time-0','expect=committer-time-1',
    'history-columns','日期','history-appearance',
    'graph-tags-off','graph-refs-compact','graph-datetime','clock-12','calendar-6',
    'git-page','pref-path','text={privateGit}','pref-verify','event=1,git-configured','prefs-close',
    'absent=graph-label-2','expect=graph-label-0','expect=graph-row-2',
    'graph-label-0','expect=graph-focus-b-0','key=27',
    'restart-profile','event=2,history-complete','size=1540x1008','absent=graph-label-2','expect=graph-label-0',
    'expect=author-time-1','expect=committer-time-2',
    'preferences','graph-page','graph-tags-on','graph-relative','prefs-close','expect=graph-label-2',
    'history-columns','history-appearance','graph-tags-off','prefs-close','absent=graph-label-2',
    'preferences','graph-page','history-horizontal','prefs-close','size=1288x720','expect=timeline-divider',
    'absent=author-resize','absent=history-author-icon-0','absent=author-time-0','absent=committer-time-0','expect=history-select',
    'preferences','graph-page','history-stacked','prefs-close','size=1540x1010','expect=committer-time-0','expect=author-time-0',
    'preferences','legibility-page','contrast-on','prefs-close','absent=prefs-close','expect=history-author-name-2'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample graphstyle -Steps $steps -NoCapture -ReportDirectory
function Read-StyleFrame([string] $Step) {
    $index=[array]::IndexOf($steps,$Step)+1
    if ($index -lt 1) {throw "Unknown graph style step $Step"}
    Get-Content -LiteralPath (Join-Path $dir ('{0:D2}.layout.json' -f $index)) -Raw | ConvertFrom-Json -AsHashtable
}
function Get-AuthorWidth([string] $Step) {
    $frame=Read-StyleFrame $Step
    $grip=$frame['author-resize']
    $header=$frame['history-author-header']
    $cell=$frame['history-author-0']
    if ($frame.Contains('history-options-close') -or !$grip -or !$header -or !$cell -or $grip[2] -lt 4 -or $cell[2] -lt 79 -or
        [math]::Abs($header[0]-$cell[0]) -gt 2 -or [math]::Abs($header[2]-$cell[2]) -gt 1 -or
        [math]::Abs($grip[0]-($header[0]-$header[2]/2-4)) -gt 2) {
        throw "Misaligned author header, drag target or cell at $Step. See $dir"
    }
    return $cell[2]
}
function Get-AuthorMenuWidth([string] $Step) {
    # The columns menu replaces the metadata header. The rows remain
    # visible and must line up with both adjacent, fully checked headers.
    $frame=Read-StyleFrame $Step
    $cell=$frame['history-author-0']
    if (!$frame['history-options-close'] -or !$frame['column-author-icon'] -or
        $frame.Contains('history-author-header') -or $frame.Contains('author-resize') -or
        !$cell -or $cell[2] -lt 79) {
        throw "Expected the columns menu and author row at $Step. See $dir"
    }
    foreach ($anchor in 'expect=author-resize','absent=history-options-close') {
        $header=(Read-StyleFrame $anchor)['history-author-header']
        if (!$header -or [math]::Abs($header[0]-$cell[0]) -gt 2 -or [math]::Abs($header[2]-$cell[2]) -gt 1) {
            throw "Author row at $Step drifted from the header at $anchor. See $dir"
        }
    }
    return $cell[2]
}
$original=Get-AuthorWidth 'expect=author-resize'
$closed=Get-AuthorWidth 'absent=history-options-close'
$enabled=Get-AuthorMenuWidth 'expect=history-author-icon-0'
$disabled=Get-AuthorMenuWidth 'absent=history-author-icon-1'
$reshown=Get-AuthorMenuWidth 'expect=history-author-name-1'
$minimum=Get-AuthorWidth 'absent=history-author-icon-2'
$larger=Get-AuthorWidth 'drag=author-resize:commit-0'
$narrow=Get-AuthorWidth 'expect=graph-relations'
$restored=Get-AuthorWidth 'size=1540x1008'
if ([math]::Abs($original-134) -gt 1 -or $larger -le $original+40 -or $narrow -ge $larger-20 -or
    [math]::Abs($restored-$larger) -gt 2) {throw "Wrong author sizes $original / $larger / $narrow / $restored"}
if ([math]::Abs($enabled-$original) -gt 1 -or [math]::Abs($disabled-$original) -gt 1 -or
    [math]::Abs($reshown-$original) -gt 1 -or [math]::Abs($closed-$original) -gt 1 -or
    [math]::Abs($minimum-80) -gt 1) {throw "Author icon changed column width or drag limit in $dir"}
foreach ($step in 'expect=author-resize','absent=history-author-icon-1','absent=history-author-0','absent=history-author-icon-2','absent=author-resize') {
    $frame=Read-StyleFrame $step
    if ($frame.Contains('history-author-icon-0')) {throw "Unexpected author icon at $step in $dir"}
}
foreach ($step in 'expect=history-author-icon-0','expect=history-author-name-1','absent=history-options-close','expect=history-author-icon-2',
    'expect=graph-relations','expect=committer-time-2','expect=history-author-name-2') {
    $frame=Read-StyleFrame $step
    $cell=$frame['history-author-0']
    $icon=$frame['history-author-icon-0']
    $name=$frame['history-author-name-0']
    if (!$cell -or !$icon -or !$name -or $name[2] -lt 79 -or
        [math]::Abs($icon[2]-16) -gt 1 -or [math]::Abs($icon[3]-16) -gt 1 -or
        [math]::Abs($icon[1]-$name[1]) -gt 1 -or
        [math]::Abs(($icon[0]-$icon[2]/2)-($cell[0]-$cell[2]/2)) -gt 2 -or
        [math]::Abs(($name[0]-$name[2]/2)-($icon[0]+$icon[2]/2)-6) -gt 2 -or
        [math]::Abs(($name[0]+$name[2]/2)-($cell[0]+$cell[2]/2)) -gt 2) {
        throw "Misaligned author icon or clipped name at $step in $dir"
    }
}
foreach ($step in 'expect=committer-time-header','expect=committer-time-2') {
    $frame=Read-StyleFrame $step
    $edge=$frame['history-author-0'][0]+$frame['history-author-0'][2]/2
    foreach ($role in 'author','committer') {
        $title=$frame["$role-time-header"]
        $time=$frame["$role-time-0"]
        if (!$title -or !$time -or $time[2] -lt 84 -or $time[0]-$time[2]/2 -le $edge -or
            [math]::Abs($title[0]-$time[0]) -gt 2 -or [math]::Abs($title[2]-$time[2]) -gt 1) {
            throw "Missing, overlapping or misaligned $role time at $step"
        }
        $edge=$time[0]+$time[2]/2
    }
}
$layout=Get-Content "$dir\data\session.json" -Raw|ConvertFrom-Json
$c=$layout.history_columns
if (!$c.show_author_icon -or !$layout.choices.high_contrast) {throw "Author icon or contrast preference missing in $dir"}
if ($c.hide_date -or !$c.show_committer_date) {throw 'Independent time columns did not survive restart or narrow layout'}
if ([math]::Abs($c.author_width-$larger) -gt 2) {throw 'Author width was lost across restart'}
if (!$c.hide_tags -or !$c.compact_branches -or !$c.clock12 -or $c.date_mode -ne 2 -or $c.date_format -ne 6) {throw "Graph choices were lost in $dir"}
if (@(git.exe -C "$dir\main" for-each-ref '--format=%(refname)' refs/remotes).Count -ne 2) {throw 'Changed tracking refs'}
if ((git.exe -C "$dir\main" tag --list) -cne 'demo-tag' -or (git.exe -C "$dir\main" status --porcelain)) {throw 'Graph rendering changed Git data'}
Write-Host "PASS $($steps.Count) commit label, author icon, relation, date, preference and restart checks"
