#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
 'side-group-0','double=wt-1','event=2,history-complete','overview','expect=library-1',
 'group-add','text=开发组','library-save','group-child','text=工具','library-save',
 'view-0','drag=library-0:group-link-1','event=1,workspace-moved-group',
 'group-toggle-0','absent=group-link-1','group-link-0','expect=library-0','absent=library-1',
 'rename-group','text=新项目','library-save','expect=library-0','group-toggle-0',
 'group-link-1','expect=library-0','edit-item-0','text=主目录','bookmark-7','library-save',
 'view-1','expect=library-0','absent=library-1','view-0','catalog-select','bulk-all',
 'catalog-search','text=feature','absent=library-0','drag=library-1:group-link-0','event=2,workspace-moved-group',
 'catalog-search','key=27','group-link-0','expect=library-0','expect=library-1',
 'group-child','text=临时','library-save','dissolve','library-save','absent=group-link-2','group-toggle-0',
 'preferences','git-page','pref-path','text={privateGit}','pref-verify','event=1,git-configured','prefs-close',
 'restart-profile','expect=tab-1','overview','absent=group-link-1','group-link-0','expect=library-0','expect=library-1')
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample tabset -Steps $steps -NoCapture -ReportDirectory
$space=(Get-Content -Raw "$dir\data\session.json"|ConvertFrom-Json).library.spaces[0]
if ($space.groups.Count -ne 2 -or $space.repos.Count -ne 2 -or $space.tabs.Count -ne 2 -or
    $space.repos[0].alias -cne '主目录' -or $space.repos[0].group -cne '新项目 / 工具' -or
    !$space.repos[0].pinned -or $space.repos[0].bookmark -ne 7 -or $space.repos[1].group -cne '新项目' -or
    $space.collapsed_groups.Count -ne 1 -or $space.collapsed_groups[0] -cne '新项目') {
    throw "Incorrect group metadata in $dir"
}
foreach ($leaf in 'main','feature','sibling-2','sibling-3') {
    if ((git.exe -C "$dir\$leaf" status --porcelain) -or $LASTEXITCODE) {throw 'Unexpected repository changes'}
}
if ((git.exe -C "$dir\main" branch --show-current) -cne 'main' -or $LASTEXITCODE) {throw 'Unexpected branch change'}
Write-Host "PASS $($steps.Count) steps for nested groups, visible multi-selection drag, bookmarks, rename, dissolve and restore"
