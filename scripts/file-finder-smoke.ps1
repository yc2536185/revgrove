#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'event=1,launch-worktree-file','key=112','text=快速查找仓库文件','key=13',
    'event=1,palette-files-ready','expect=palette-row-2','absent=palette-row-3',
    'text=暂存.txt','event=2,palette-files-ready','expect=palette-row-0','absent=palette-row-1',
    'key=13','event=1,launch-index-file','expect=pane-index',
    'palette','text=/设备 文件夹\历1txt','event=3,palette-files-ready','expect=palette-row-0','absent=palette-row-1',
    'palette-row-0','event=1,launch-file-history','expect=history-search',
    'palette','text=/新改动.txt','event=4,palette-files-ready','absent=palette-row-0','key=13',
    'expect=dismiss-palette','key=27','palette','text=/MAIN.RS','event=5,palette-files-ready',
    'expect=palette-row-0','absent=palette-row-1'
)
$finish=@(
    'key=13','event=2,launch-worktree-file','expect=pane-worktree',
    'side-group-0','double=wt-1','event=3,history-complete','expect=tab-1','palette','text=/暂存.txt',
    'event=6,palette-files-ready','absent=palette-row-0','key=27','tab-0','expect=tab-0'
)
foreach ($ro in $false,$true) {
    $edit=if ($ro){@('absent=palette-editor')}else{@('expect=palette-editor','palette-editor','palette-editor')}
    $dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample filepaths -Steps ($steps+$edit+$finish) -NoCapture -ReadOnly:$ro -ReportDirectory
    if ($ro -and (Test-Path "$dir\data\session.json")) {throw 'Read-only mode saved a session'}
    if ((Get-FileHash -LiteralPath "$dir\main\.git\index").Hash -cne (Get-Content -LiteralPath "$dir\index.before").Trim()) {throw 'File lookup changed the index'}
    foreach ($sample in @{Path='main\main.rs';Body='unstaged'},@{Path='main\暂存.txt';Body='after'},@{Path='feature\main.rs';Body='linked edit'}) {
        if ([IO.File]::ReadAllText((Join-Path $dir $sample.Path)) -cne $sample.Body) {throw 'File lookup changed a file'}
    }
    $log=Get-Content "$dir\events.tsv" -Raw
    if ($log -match '\t(write-|error |plan-confirmed)' -or $log.Contains('暂存.txt') -or $log.Contains('MAIN.RS')) {throw 'Unexpected write or file query in diagnostic events'}
}
Write-Host "PASS $((($steps.Count+$finish.Count)*2)+4) read-only and editable file queries, Git status destinations and linked checkout isolation"
