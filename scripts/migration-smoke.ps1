#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'overview','workspace-import','text={fixture}\preference.json','exchange-start','event=1,workspace-import-ready',
    'expect=import-space-1','exchange-apply','event=1,workspace-imported','expect=workspace-1','workspace-2',
    'expect=library-1','workspace-export','export-all','text={fixture}\saved.json','exchange-start',
    'event=1,workspace-exported','exchange-start','event=1,workspace-transfer-error','exchange-close','workspace-import',
    'text={fixture}\saved.json','exchange-start','event=2,workspace-import-ready','import-check-0','exchange-close',
    'absent=workspace-3','tab-1'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample migration -Steps $steps -ReportDirectory -NoCapture
$session=Get-Content -Raw -LiteralPath "$dir\data\session.json" | ConvertFrom-Json
$json=Get-Content -Raw -LiteralPath "$dir\saved.json"
$export=$json|ConvertFrom-Json
$original=(Get-Content -Raw -LiteralPath "$dir\original.sha256").Trim()
if ((Get-FileHash -LiteralPath "$dir\preference.json").Hash -cne $original) {throw 'Modified input'}
if ($session.library.spaces.Count -ne 3 -or $session.library.current -ne 2 -or $session.library.spaces[2].selected -ne 1) {throw 'Failed to restore the active linked checkout'}
if ($export.spaces.Count -ne 3 -or $export.spaces[0].repos.Count -ne 1 -or $export.spaces[2].name -cne '默认空间 (2)') {throw 'Merge overwrote an existing workspace'}
if ($export.spaces[1].repos.Count -ne 2 -or !$export.spaces[1].repos[0].pinned -or
    $export.spaces[1].repos[0].group -cne '研发 / 设备' -or $export.spaces[2].repos[1].alias -cne '并行树') {throw 'Lost aliases or nested groups'}
if ($json -match 'not-for-backup|do-not-use|never-run|skip-invalid|settings|recovery|credential') {throw 'Backup contains unrelated private data'}
if ((git.exe -C "$dir\main" status --porcelain) -or (git.exe -C "$dir\feature" status --porcelain)) {throw 'Changed a repository'}
Write-Host "PASS $($steps.Count) desktop steps for workspace import, review, export, refusal to overwrite and cancellation"