#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'preferences','pref-teal','pref-light','pref-tight','pref-unified','pref-wrap',
    'reading-page','pref-font-plus','pref-tab-minus','pref-whitespace','pref-endings','pref-no-inline','pref-no-map',
    'workspace-page','pref-switch','pref-home','pref-3','git-page','event=1,git-version',
    'pref-path','text={privateGit}','pref-verify','event=1,git-configured','shortcut-page','about-page',
    'prefs-close','restart-profile','expect=library-0','tab-0','event=2,diff-ready','add-worktree',
    'text={fixture}\new-ui-worktree','key=9','text=ui/new','plan-preview','plan-confirm','event=1,write-ok',
    'expect=tab-1','event=3,diff-ready'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample workflow -Steps $steps -ReportDirectory -NoCapture
$state=Get-Content -Raw "$dir\data\session.json"|ConvertFrom-Json
if (!$state.light -or !$state.unified -or !$state.choices.wrap -or $state.choices.density -ne 'Compact' -or
    $state.choices.accent -ne 'Teal' -or $state.warm_tabs -ne 3) {throw 'Visual choices were not retained'}
$style=$state.choices.reading
if ($style.font_size -ne 14 -or $style.tab_width -ne 3 -or !$style.whitespace -or !$style.endings -or $style.minimap -or $style.inline) {
    throw 'Diff style was not retained'
}
if (!$state.choices.home -or !$state.choices.open_added -or $state.library.spaces[0].selected -ne 1) {throw 'Activation preference failed'}
if ((git.exe -C "$dir\new-ui-worktree" branch --show-current) -cne 'ui/new' -or $LASTEXITCODE) {throw 'Checkout was not created'}
if ((git.exe -C "$dir\main" status --porcelain) -or (git.exe -C "$dir\feature" status --porcelain)) {throw 'Source or sibling files changed'}
$events=Get-Content "$dir\events.tsv"
if (@($events -match '\twindow-created$').Count -ne 2 -or !($events -match 'unified=true wrap=true')) {throw 'Profile was not restored on launch'}
Write-Host "PASS $($steps.Count) desktop steps including restart with no Git on PATH, persistent theme and Worktree activation"