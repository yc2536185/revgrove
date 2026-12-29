#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $ReferenceRepo=(Join-Path $PSScriptRoot '..\..\SourceGit')
)
# All paths and input target a new clone on the dedicated test desktop.
$ErrorActionPreference='Stop'
# The release merge lists README.md first in Git order but near the
# bottom of the file tree. Shrink once while selected and once after
# scrolling away, then repeat both cases for a history row.
$steps=@(
    'size=1506x979','expect=file-0','size=1270x780','expect=rail-files',
    'size=1506x979','expect=file-0','wheel=file-0:25','absent=file-0',
    'size=1270x780','absent=file-0','size=1506x979','commit-8',
    'event=2,diff-ready','expect=commit-8','size=1110x596','expect=rail-history',
    'size=1506x979','expect=commit-8','wheel=commit-8:-25','absent=commit-8',
    'size=1110x596','absent=commit-8','size=1506x979',
    'side-group-0','expect=wt-1','double=wt-1','wait=600','overview','expect=library-1','pin-0',
    'edit-item-0','text=本地项目','key=9','text=研发分组','library-save',
    'group-link-0','expect=library-0','view-0',
    'workspace-add','text=第二空间','library-save','scan','text={fixture}',
    'key=9','text=扫描导入','library-save','expect=check-path-1','library-save',
    'expect=library-1','workspace-0','group-link-0','expect=library-0'
)
$directory=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample source -ReferenceRepo $ReferenceRepo -Steps $steps -NoCapture -ReportDirectory
function Get-WorkspaceFrame([int]$Step) {
    Get-Content -LiteralPath (Join-Path $directory ('{0:D2}.layout.json' -f $Step)) -Raw | ConvertFrom-Json -AsHashtable
}
function Test-WorkspaceResize([string]$Rail,[string]$Row,[int]$Start,[int]$End,[bool]$Visible) {
    $before=Get-WorkspaceFrame $Start
    $after=Get-WorkspaceFrame $End
    if (!$before[$Rail] -or !$after[$Rail] -or $before[$Rail][3] -le $after[$Rail][3]+30) {
        throw "The $Rail viewport did not shrink in $directory."
    }
    foreach($frame in $before,$after){
        $box=$frame[$Row]
        if (($Visible -and (!$box -or $box[3] -lt 27)) -or (!$Visible -and $box)) {
            throw "Wrong $Row visibility after resize at step $End. See $directory."
        }
    }
    Write-Host "$Row visible=$Visible, viewport $($before[$Rail][3]) -> $($after[$Rail][3]) DIP"
}
Test-WorkspaceResize 'rail-files' 'file-0' 2 4 $true
Test-WorkspaceResize 'rail-files' 'file-0' 8 10 $false
Test-WorkspaceResize 'rail-history' 'commit-8' 14 16 $true
Test-WorkspaceResize 'rail-history' 'commit-8' 20 22 $false
$session=Get-Content -LiteralPath (Join-Path $directory 'data\session.json') -Raw |ConvertFrom-Json
$spaces=$session.library.spaces
if ($spaces.Count -ne 2 -or $session.library.current -ne 0) { throw 'Workspace selection was not restored.' }
$first=$spaces[0]
if ($first.tabs.Count -ne 2 -or $first.selected -ne 1 -or $first.tabs[1] -notmatch '[\\/]feature$') {
    throw 'Worktree tab selection was not restored.'
}
$main=$first.repos |Where-Object {$_.path -match '[\\/]ui-sample$'}
if (!$main.pinned -or $main.group -ne '研发分组' -or $main.alias -ne '本地项目') { throw 'Alias, group or pin lost.' }
$second=$spaces[1]
if ($second.name -ne '第二空间' -or $second.repos.Count -ne 2 -or $second.tabs.Count -ne 0) { throw 'Scan changed tabs or lost results.' }
foreach ($item in $second.repos) {
    if ($item.group -ne '扫描导入' -or $item.alias -or $item.pinned) { throw 'Metadata leaked across workspaces.' }
}
$last=Get-Content -Raw (Join-Path $directory ('{0:D2}.layout.json' -f $steps.Count))|ConvertFrom-Json -AsHashtable
if ($last.Contains('library-1') -or !$last.Contains('library-0')) { throw 'Filtering by group failed.' }
Write-Host "PASS workspace round trip, Chinese labels, Worktree tab selection, scanner and library filters ($($steps.Count) steps)."
