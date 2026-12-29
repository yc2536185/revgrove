#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
# Only inspect program selection. Do not launch terminal/editor processes.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
 'local','event=2,diff-ready','right=file-0','expect=file-editor','expect=file-external-diff',
 'file-external-diff','expect=term-wt','expect=editor-choose','expect=folder-editor-choose','expect=diffapp-choose',
 'expect=manager-system-selected','manager-windows','expect=manager-windows-selected',
 'term-bash','term-pwsh','term-wt','term-cmd','git-page','pref-path','text={privateGit}',
 'pref-verify','event=1,git-configured','programs-page','expect=term-cmd','prefs-close',
 'restart-profile','event=2,history-complete','right=file-0','expect=file-external-diff','absent=file-editor',
 'key=27','preferences','programs-page','size=962x685','expect=term-wt','expect=manager-windows-selected',
 'manager-system','expect=manager-system-selected','prefs-close'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $steps -NoCapture -ReportDirectory
$s=Get-Content "$dir\data\session.json" -Raw |ConvertFrom-Json
if ($s.choices.windows_explorer -isnot [bool] -or $s.choices.windows_explorer -or
    $s.choices.programs.terminal -cne 'Command' -or $s.choices.programs.compare -or $s.choices.programs.editor) {
    throw 'Unexpected desktop tools after restarting'
}
$other=@(
 'local','event=2,diff-ready','right=file-0','expect=file-reveal','absent=file-editor','absent=file-external-diff','key=27',
 'preferences','programs-page','expect=manager-system-selected','manager-windows','expect=manager-windows-selected','prefs-close'
)
$readonly=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $other -NoCapture -ReportDirectory -ReadOnly
if (Test-Path "$readonly\data\session.json") {throw 'Read-only launch persisted tool settings'}
foreach ($run in $dir, $readonly) {
    if ((Get-Content -LiteralPath "$run\events.tsv" -Raw) -match '\t(external-diff-started|write-ok|explorer-(folder-accepted|file-accepted|failed))') {
        throw 'Settings launched an external tool, attempted file navigation or changed Git'
    }
}
Write-Host "PASS $($steps.Count+$other.Count) program configuration, menu and read-only steps without starting a user application"
