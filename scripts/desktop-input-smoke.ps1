#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
# Clipboard commands are checked for availability, never invoked here.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'key=112','text=键盘快捷键','key=13','expect=keys-sourcegit','keys-sourcegit','prefs-close',
    'key=112','expect=keys-rust','size=960x640','key=27','overview','edit-item-0',
    'text=输入试验','key=9','text=中文分组','right=catalog-group-field','expect=input-all',
    'absent=input-copy','key=35','key=13','absent=input-all',
    'right=catalog-group-field','expect=input-copy','expect=input-cut','input-delete',
    'right=catalog-group-field','absent=input-all','input-undo',
    'right=catalog-group-field','expect=input-redo','input-redo',
    'right=catalog-group-field','absent=input-all','input-undo',
    'right=catalog-group-field','expect=input-all','key=27','absent=input-all',
    'key=35','text=续写','library-save','expect=library-0','preferences','git-page',
    'pref-path','text={privateGit}','pref-verify','event=1,git-configured',
    'prefs-close','restart-profile','key=112','expect=keys-rust','keys-rust',
    'key=27','key=112','expect=dismiss-palette','key=27'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample tabset -Steps $steps -NoCapture -ReportDirectory
$s=Get-Content -Raw "$dir\data\session.json"|ConvertFrom-Json
$item=$s.library.spaces[0].repos[0]
if ($s.choices.classic_keys -or $item.alias -cne '输入试验' -or $item.group -cne '中文分组续写') {
    throw 'Did not preserve editor selection, restored focus or selected key profile'
}
if ((Get-Content "$dir\events.tsv" | Where-Object {$_ -match '\t(write-ok|write-error|plan-confirmed)$'})) {throw 'Unexpected write'}
foreach ($leaf in 'main','feature','sibling-2','sibling-3') {
    if ((git.exe -C "$dir\$leaf" status --porcelain) -or $LASTEXITCODE) {throw 'A keyboard route changed the sample'}
}
Write-Host "PASS $($steps.Count) steps for original and Rust keys, restart, Unicode menu navigation and undo/redo"
