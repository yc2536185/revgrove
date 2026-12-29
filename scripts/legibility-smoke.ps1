#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'preferences','legibility-page','font-segoe','font-15','contrast-on','prefs-close',
    'size=920x660','expect=history','expect=activity-open','overview','expect=workspace-manage','workspace-manage',
    'expect=ws-save','ws-close','tab-0','local','expect=pane-worktree','activity-open','expect=activity-row-0',
    'activity-close','preferences','legibility-page','expect=contrast-off','font-12','font-14','font-deng',
    'git-page','pref-path','text={privateGit}','pref-verify','event=1,git-configured','prefs-close','restart-profile',
    'event=2,history-complete','preferences','legibility-page','expect=font-13','expect=contrast-on',
    'contrast-system','prefs-close','restart-profile','event=3,history-complete',
    'preferences','legibility-page','expect=contrast-system','prefs-close',
    'key=112','text=放大界面文字','key=13','absent=dismiss-palette'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample tabset -RustExe $RustExe -Steps $steps -ReportDirectory -NoCapture
$settings=Get-Content "$dir\data\session.json" -Raw|ConvertFrom-Json
if ($settings.choices.ui_font -cne 'Deng' -or $settings.choices.font_pixels -ne 15 -or !$settings.choices.high_contrast) { throw "Missing desktop choices in $dir" }
if (!$settings.choices.system_contrast -or $settings.PSObject.Properties.Name -contains 'windows_contrast') {
    throw 'Contrast preference was lost or runtime OS state was persisted'
}
if ($settings.choices.reading.font_size -ne 13) {throw 'UI change also altered Diff code size'}
if ((git.exe -C "$dir\main" status --porcelain) -or $LASTEXITCODE) {throw 'Unexpected Git change'}
Write-Host "PASS $($steps.Count) text size, font family, contrast, compact layout, launcher command and restart checks"
