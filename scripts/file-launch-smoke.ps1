#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'event=1,launch-worktree-file','expect=pane-worktree','expect=tab-0','absent=tab-1',
    'minimize','launch=stagedfile','event=1,dispatch-open','restored',
    'event=1,launch-index-file','expect=pane-index','absent=tab-1',
    'launch=cleanfile','event=2,dispatch-open','event=1,launch-file-history','expect=history-search','absent=pane-index','absent=tab-1',
    'launch=linkedfile','event=3,dispatch-open','event=2,launch-worktree-file','expect=tab-1','absent=tab-2',
    'launch=unstagedfile','event=4,dispatch-open','event=3,launch-worktree-file','expect=pane-worktree','absent=tab-2'
)
foreach ($ro in $false,$true) {
    $dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample filepaths -Steps $steps -NoCapture -ReadOnly:$ro -ReportDirectory
    if ($ro) {
        if (Test-Path "$dir\data\session.json") {throw 'Read-only file launch persisted a session'}
    } else {
        $session=Get-Content "$dir\data\session.json" -Raw|ConvertFrom-Json
        $space=$session.library.spaces[0]
        if ($space.tabs.Count -ne 2 -or $space.repos.Count -ne 2 -or $space.selected -ne 0 -or
            [IO.Path]::GetFullPath($space.tabs[0]) -ine "$dir\main" -or [IO.Path]::GetFullPath($space.tabs[1]) -ine "$dir\feature") {
            throw "A file path or duplicate was persisted. Check $dir"
        }
    }
    if ((Get-FileHash -LiteralPath "$dir\main\.git\index").Hash -cne (Get-Content -LiteralPath "$dir\index.before").Trim()) {throw 'Index bytes changed'}
    if ([IO.File]::ReadAllText("$dir\feature\main.rs") -cne 'linked edit' -or
        [IO.File]::ReadAllText("$dir\main\main.rs") -cne 'unstaged' -or
        [IO.File]::ReadAllText("$dir\main\暂存.txt") -cne 'after' -or
        [IO.File]::ReadAllText("$dir\main\设备 文件夹\新改动.txt") -cne '未跟踪') {throw 'File contents changed'}
    if ((Get-Content -LiteralPath "$dir\events.tsv" -Raw) -match '\t(write-|error |plan-confirmed|stage-file-confirmed)') {throw 'File navigation failed or requested an edit'}
}
Write-Host "PASS $($steps.Count*2) steps for file launch, owner activation, correct staged side, literal history and linked checkout routing"
