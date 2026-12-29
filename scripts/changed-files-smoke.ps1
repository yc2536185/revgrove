#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
# MM must yield two separate destinations. Removed from index and then
# recreated on disk is another two-record porcelain case for the same path.
$steps=@(
    'palette','text=/未跟踪.txt','event=1,palette-files-ready','absent=palette-row-0',
    'palette-file-scope','event=1,palette-changes-ready','absent=palette-editor',
    'expect=palette-row-0','absent=palette-row-1','key=13','event=1,palette-open-worktree',
    'palette','text=//MAIN.RS','expect=palette-row-1','absent=palette-row-2',
    'key=40','key=13','event=1,palette-open-index',
    'palette','text=//main.rs','palette-row-0','event=2,palette-open-worktree',
    'palette','text=//新暂存.txt','expect=palette-row-0','absent=palette-row-1',
    'key=13','event=2,palette-open-index',
    'palette','text=//改名前.txt','expect=palette-row-0','absent=palette-row-1',
    'key=13','event=3,palette-open-index',
    'palette','text=//已删除.txt','expect=palette-row-1','absent=palette-row-2',
    'palette-file-scope','event=2,palette-files-ready','expect=palette-row-0','absent=palette-row-1',
    'key=27','palette','text=//刚创建.txt','absent=palette-row-0',
    'new-palette-file','expect=palette-row-0','key=13','event=3,palette-open-worktree',
    'side-group-0','double=wt-1','expect=tab-1','palette','text=//新暂存.txt','absent=palette-row-0','key=13',
    'expect=dismiss-palette','key=27','tab-0','expect=tab-0'
)
foreach($ro in $false,$true){
    $dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample changefinder -RustExe $RustExe -Steps $steps -ReadOnly:$ro -ReportDirectory -NoCapture
    if ((Get-FileHash -LiteralPath "$dir\main\.git\index").Hash -cne (Get-Content "$dir\index.before").Trim() -or
        (git.exe -C "$dir\main" rev-parse HEAD) -cne (Get-Content "$dir\head.before").Trim() -or
        (git.exe -C "$dir\main" show ':main.rs') -cne 'staged main' -or
        [IO.File]::ReadAllText("$dir\main\main.rs") -cne 'working main') {throw 'Index, working file or HEAD changed'}
    if ($ro -and (Test-Path "$dir\data\session.json")) {throw 'Read-only lookup saved the profile'}
    $events=Get-Content -Raw "$dir\events.tsv"
    if ($events -match 'write-|plan-confirmed|刚创建|未跟踪\.txt|改名前\.txt|新暂存\.txt') {throw 'Unexpected write or file name in trace'}
    if ([regex]::Matches($events,'palette-open-worktree').Count -ne 3 -or
        [regex]::Matches($events,'palette-open-index').Count -ne 3){throw 'Unintended side was opened'}
}
$unborn=@(
    'key=112','text=快速查找仓库文件','key=13','expect=palette-file-scope','expect=palette-row-1',
    'absent=palette-editor','text=未提交.txt','palette-row-0','event=1,palette-open-worktree','expect=pane-worktree',
    'key=112','text=查找本地变更文件','key=13','expect=palette-file-scope',
    'text=首个文件','palette-row-0','event=1,palette-open-index','expect=pane-index'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample unborn-files -RustExe $RustExe -Steps $unborn -ReportDirectory -NoCapture
if ((Get-FileHash -LiteralPath "$dir\main\.git\index").Hash -cne (Get-Content "$dir\index.before").Trim() -or
    (Test-Path "$dir\main\.git\refs\heads\main")) {throw 'Startup query modified an unborn checkout'}
Write-Host "PASS $($steps.Count*2+$unborn.Count) checks across index, worktree, rename, refreshed lookup, unborn and isolated read-only windows"
