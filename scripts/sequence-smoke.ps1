#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('Merge','Rebase','Manual','Abort','Stale')][string[]]$Case=@('Merge','Rebase','Manual','Abort','Stale')
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$checks=0
foreach ($kind in $Case) {
    $method=if ($kind -eq 'Rebase') {'rebase-ref'}else{'merge-ref'}
    $steps=@('manage-branches','event=1,refs-ready','hub-row-1',$method,'expect=plan-confirm','plan-confirm',
        'event=1,write-error','inspect-operation','event=1,sequence-ready','expect=sequence-banner','conflict-inspect',
        'event=1,conflict-ready','conflict-base','conflict-next','expect=copy-conflict-0','conflict-both')
    switch ($kind) {
        'Merge' {
            $steps+=@('resolve-mark','event=1,plan-rejected','absent=plan-confirm','plan-cancel',
                'resolve-ours','plan-confirm','event=1,write-ok','event=2,sequence-ready','undo-resolution-0',
                'plan-confirm','event=2,write-ok','event=3,sequence-ready','conflict-inspect','event=2,conflict-ready',
                'resolve-theirs','plan-confirm','event=3,write-ok','event=4,sequence-ready','resume','plan-confirm',
                'event=4,write-ok','absent=sequence-banner')
        }
        'Rebase' {
            $steps+=@('resolve-theirs','plan-confirm','event=1,write-ok','event=2,sequence-ready','resume',
                'plan-confirm','event=2,write-ok','absent=sequence-banner')
        }
        'Manual' {
            $steps+=@('resolve-externally','conflict-refresh','event=2,conflict-ready','resolve-mark',
                'plan-confirm','event=1,write-ok','event=2,sequence-ready','resume','plan-confirm','event=2,write-ok',
                'absent=sequence-banner')
        }
        'Abort' {
            $steps+=@('conflict-close','abort','plan-confirm','event=1,write-ok','absent=sequence-banner')
        }
        'Stale' {
            $steps+=@('resolve-theirs','expect=plan-confirm','resolve-externally','plan-confirm',
                       'event=2,write-error','absent=plan-confirm','expect=plan-retry')
        }
    }
    $dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample divergent -Steps $steps -ReportDirectory -NoCapture
    $checks+=$steps.Count
    $root="$dir\main"
    $branch=git.exe -C $root branch --show-current
    $parents=((git.exe -C $root rev-list --parents -1 HEAD) -split ' ').Count - 1
    $content=[IO.File]::ReadAllText("$root\main.rs")
    $expected=switch($kind) {
        'Merge' {'topic();'}
        'Rebase' {'current();'}
        'Abort' {'current();'}
        default {'current(); topic();'}
    }
    if ($content -cne "fn main() { $expected }`n") {throw "$kind wrong content $content"}
    if ($branch -cne 'main') {throw "$kind switched branch"}
    if ((git.exe -C "$dir\feature" rev-parse HEAD) -ne (git.exe -C $root rev-parse demo-tag)) {throw "$kind sibling HEAD changed"}
    if (git.exe -C "$dir\feature" status --porcelain) {throw "$kind sibling changed"}
    if ($kind -eq 'Stale') {
        if (!(Test-Path "$root\.git\MERGE_HEAD") -or @(git.exe -C $root ls-files --unmerged).Count -ne 3) {throw 'Stale preview modified the index'}
    } else {
        if (git.exe -C $root status --porcelain) {throw "$kind dirty checkout"}
        if ((Test-Path "$root\.git\MERGE_HEAD") -or (Test-Path "$root\.git\rebase-merge")) {throw "$kind still pending"}
        if ($kind -eq 'Abort') {
            if ((git.exe -C $root rev-parse HEAD) -ne (git.exe -C $root rev-parse ORIG_HEAD)) {throw 'Abort changed HEAD'}
        } elseif ($kind -eq 'Rebase') {
            if ($parents -ne 1 -or (git.exe -C $root rev-parse HEAD~1) -ne (git.exe -C $root rev-parse spare)) {throw 'Wrong rebase result'}
        } elseif ($parents -ne 2 -or (git.exe -C $root rev-parse 'HEAD^2') -ne (git.exe -C $root rev-parse spare)) {throw 'Wrong merge result'}
    }
    Write-Host "PASS $kind"
}
Write-Host "PASS $checks private desktop steps covering operation control and conflict resolution"