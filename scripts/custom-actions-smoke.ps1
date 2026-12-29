#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
# The sole runnable program in this session is the private pinned Git. No
# registered programs, repository hooks, credential helpers or shell sessions.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'preferences','custom-page','tool-new','text=拒绝脚本','tool-program','text=relative.cmd',
    'tool-save','event=1,tool-rejected','absent=tool-preview-0','tool-back',
    'tool-new','text=检查对象','key=9','text={privateGit}','key=9',
    'text=-C','key=13','text=${REPO}','key=13','text=rev-parse','key=13','text=--verify','key=13','text=${SHA}',
    'tool-save','event=1,tool-saved','git-page','pref-path','text={privateGit}','pref-verify',
    'event=1,git-configured','prefs-close','restart-profile','event=2,history-complete',
    'right=commit-1','commit-custom','tool-preview-0','event=1,tool-reviewed','expect=tool-run',
    'key=13','expect=tool-run','tool-back','tool-preview-0','event=2,tool-reviewed','tool-run',
    'event=1,tool-finished','expect=tool-copy','tool-back','prefs-close','event=3,history-complete',
    'manage-tags','event=1,refs-ready','ref-custom','tool-preview-0','event=3,tool-reviewed','expect=tool-run',
    'tool-back','tool-edit-0','expect=tool-args','tool-back','tool-remove-0','expect=tool-delete','tool-back',
    'expect=tool-preview-0','prefs-close','key=112','text=自定义动作','key=13','expect=tool-edit-0','prefs-close'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample topic -Steps $steps -NoCapture -ReportDirectory
$actions=(Get-Content "$dir\data\session.json" -Raw|ConvertFrom-Json).choices.custom_actions
if ($actions.Count -ne 1 -or $actions[0].name -cne '检查对象' -or ($actions[0].args -join '|') -cne '-C|${REPO}|rev-parse|--verify|${SHA}') {throw 'Saved arguments changed'}
$log=Get-Content "$dir\events.tsv" -Raw
if ([regex]::Matches($log,"\ttool-start").Count -ne 1 -or $log -match '\t(write-ok|tool-failed)') {throw 'Unexpected action'}
if ((git.exe -C "$dir\main" status --porcelain) -or $LASTEXITCODE) {throw 'Unexpected changes in test checkout'}
$fileSteps=@(
    'local','event=2,diff-ready','right=file-0','file-custom','tool-new','text=计算工作区对象名','tool-program',
    'text={privateGit}','tool-args','text=hash-object','key=13','text=--no-filters','key=13','text=--','key=13',
    'text=${FILE}','tool-save','event=1,tool-saved','tool-preview-0','event=1,tool-reviewed','tool-run',
    'event=1,tool-finished','tool-back','prefs-close','event=2,history-complete','preferences','custom-page',
    'tool-preview-0','event=1,tool-refused','absent=tool-run','tool-back','tool-remove-0','tool-delete',
    'event=1,tool-removed','absent=tool-edit-0','prefs-close'
)
$fileDir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $fileSteps -NoCapture -ReportDirectory
if ((Get-Content "$fileDir\data\session.json" -Raw|ConvertFrom-Json).choices.custom_actions.Count -ne 0) {throw 'Action removal not saved'}
$other=@('local','event=2,diff-ready','right=file-0','absent=file-custom','key=27','preferences','custom-page','absent=tool-new','prefs-close')
$readonly=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $other -NoCapture -ReportDirectory -ReadOnly
if (Test-Path "$readonly\data\session.json") {throw 'Read-only window saved settings'}
Write-Host "PASS $($steps.Count+$fileSteps.Count+$other.Count) local action editing, context, confirmation, restart, process and read-only steps"
