#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$base=@(
    'local','event=2,diff-ready','expect=pane-worktree','expect=pane-index','expect=other-file-0',
    'inspect-index=initial','other-file-0','event=1,side-index','event=3,diff-ready',
    'other-file-0','event=1,side-worktree','event=4,diff-ready','size=980x698','expect=file-0',
    'drag=file-0:pane-index'
)
$steps=$base+@(
    'expect=plan-confirm','plan-cancel','inspect-index=cancelled','drag=file-0:pane-index',
    'expect=plan-confirm','plan-confirm','event=1,write-ok','event=2,history-complete','inspect-index=staged',
    'expect=other-file-0','drag=other-file-0:pane-worktree','expect=plan-confirm','plan-confirm',
    'event=2,write-ok','event=3,history-complete','inspect-index=unstaged','changes-compact',
    'absent=other-file-0','absent=pane-worktree','preferences','workspace-page','pref-dual','prefs-close',
    'expect=pane-index','absent=other-file-0','expect=file-0'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $steps -NoCapture -ReportDirectory
function Confirm-Panes([string]$Fixture,[bool]$ReadOnly) {
    $root=Join-Path $Fixture 'main'
    $head=git.exe -C $root rev-parse 'HEAD:main.rs'
    if (!$head -or $LASTEXITCODE) {throw 'Missing sample blob'}
    $work=git.exe -C $root hash-object --no-filters -- main.rs
    if (!$work -or $LASTEXITCODE) {throw 'Missing working copy'}
    $initial=[IO.File]::ReadAllText("$Fixture\initial.oid")
    $cancelled=[IO.File]::ReadAllText("$Fixture\cancelled.oid")
    if ($initial -ne $cancelled -or $initial -in @($head,$work)) {throw 'The preview changed the staged blob'}
    $events=Get-Content -Raw "$Fixture\events.tsv"
    if ($ReadOnly) {
        if ($events -match '\t(drop-stage-preview|drop-unstage-preview|write-ok|plan-confirmed)') {throw 'Read-only drag scheduled a command'}
    } else {
        if ([IO.File]::ReadAllText("$Fixture\staged.oid") -cne $work -or
            [IO.File]::ReadAllText("$Fixture\unstaged.oid") -cne $head -or
            [regex]::Matches($events,'\twrite-ok').Count -ne 2 -or
            [regex]::Matches($events,'\tdrop-stage-preview').Count -ne 2 -or
            [regex]::Matches($events,'\tdrop-unstage-preview').Count -ne 1) {throw 'Wrong bytes or preview count after drag'}
    }
    if ([IO.File]::ReadAllText("$root\新文件.txt") -cne 'user-created' -or
        ![IO.File]::ReadAllText("$root\main.rs").Contains('new_line();') -or
        (git.exe -C $root rev-list --count HEAD) -ne '1') {throw 'Disk contents or HEAD changed'}
}
Confirm-Panes $dir $false
$other=$base+@('wait=350','absent=plan-confirm','inspect-index=cancelled','expect=other-file-0')
$ro=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $other -NoCapture -ReadOnly -ReportDirectory
Confirm-Panes $ro $true
Write-Host "PASS $($steps.Count+$other.Count) two-pane steps, side switching, cancel and indexed byte checks, read-only protection"
