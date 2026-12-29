#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'expect=window-mode','right=commit-0','expect=commit-browse','key=27',
    'local','right=file-0','expect=file-history','key=27','已暂存','expect=file-0',
    'patch-tools','expect=patch-export','key=27',
    'manage-trees','event=1,trees-ready','hub-row-1','expect=tree-open','key=27',
    'manage-branches','event=1,refs-ready','hub-row-1','expect=ref-compare','key=27',
    'connect-remotes','event=1,remote-listed','key=27',
    'manage-stash','event=1,stashes-ready','key=27',
    'key=112','text=仓库设置','key=13','event=1,repo-settings-ready',
    'repo-settings-ignore','expect=repo-settings-close','key=27',
    'activity-open','expect=activity-row-0','activity-messages','absent=activity-row-0','key=27',
    'overview','expect=library-0','expect=window-mode'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -RustExe $RustExe -Steps $steps -NoCapture -ReadOnly -ReportDirectory
$writes=@(
    'action-menu','sync-fetch','sync-pull','sync-push','sync-upstream','run-action','plan-confirm','recovery',
    'home-init','home-clone','connect-init','connect-clone','connect-submit','add-worktree','tree-add',
    'tree-unlock','tree-lock','tree-remove','tree-move','delete-branch','ref-switch','ref-detach',
    'commit-branch','commit-tag','commit-worktree','commit-pick','commit-revert','commit-detach','commit-merge','commit-rebase',
    'file-stage','file-discard','file-unstage','repo-ignore-add','repo-settings-apply','patch-apply','patch-restore',
    '暂存选区','取消暂存选区','暂存文件','取消暂存文件','提交'
)
$frames=@(Get-ChildItem -LiteralPath $dir -File -Filter '*.layout.json')
if ($frames.Count -ne $steps.Count+1) {throw 'Incomplete private desktop recording'}
foreach ($frame in $frames) {
    $regions=Get-Content -LiteralPath $frame.FullName -Raw|ConvertFrom-Json -AsHashtable
    foreach ($id in $writes) {if ($regions.ContainsKey($id)) {throw "Unexpected write control in $($frame.Name) ($id)"}}
}
$before=Get-Content -LiteralPath "$dir\before.json" -Raw|ConvertFrom-Json -AsHashtable
if ($before.Count -ne 8) {throw 'Incomplete fixture'}
foreach ($name in $before.Keys) {
    if ((Get-FileHash -LiteralPath "$dir\main\$name").Hash -cne $before[$name]) {throw "Changed file $name"}
}
if ((Test-Path -LiteralPath "$dir\data\session.json") -or (Test-Path -LiteralPath "$dir\data\recovery")) {throw 'A read-only window wrote the shared session or recovery data'}
if (@(git.exe -C "$dir\main" worktree list --porcelain | Where-Object {$_ -like 'worktree *'}).Count -ne 2 -or $LASTEXITCODE) {throw 'Worktree list changed'}
if ([IO.File]::ReadAllText("$dir\events.tsv") -match '\t(write-|patch-applied|sync-complete|clone-complete|repo-settings-applied)') {throw 'Unexpected write operation'}
Write-Host "PASS $($steps.Count) read-only steps across $($frames.Count) frames with all eight original file hashes unchanged"
