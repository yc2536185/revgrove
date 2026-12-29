#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
 'overview','workspace-manage','expect=ws-name','size=980x688','ws-add','text=测试空间',
 'ws-color-2','ws-up','ws-save','event=1,workspace-profiles-saved','expect=workspace-1','expect=tab-0',
 'workspace-manage','ws-select-0','ws-remove','ws-confirm-remove','ws-close','expect=workspace-1',
 'workspace-manage','ws-add','text=测试空间','ws-save','expect=ws-close','ws-close','absent=workspace-2',
 'workspace-manage','right=ws-name','input-all','text=主项目','ws-folder','text={fixture}\目标 文件夹',
 'ws-empty','ws-color-3','ws-save','event=2,workspace-profiles-saved','expect=tab-0',
 'connect-clone','connect-url','text=https://example.invalid/org/test.git','connect-suggest','event=1,clone-suggested',
 'connect-cancel','absent=connect-url','preferences','git-page','pref-path','text={privateGit}',
 'pref-verify','event=1,git-configured','prefs-close','restart-profile','expect=library-0','absent=tab-0',
 'workspace-manage','key=38','key=13','event=3,workspace-profiles-saved','expect=home-init',
 'workspace-manage','ws-select-1','ws-activate','event=4,workspace-profiles-saved','expect=library-0','absent=tab-0')
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample workflow -Steps $steps -NoCapture -ReportDirectory
$state=Get-Content -Raw "$dir\data\session.json"|ConvertFrom-Json
$spaces=$state.library.spaces
if ($spaces.Count -ne 2 -or $state.library.current -ne 1 -or $spaces[0].name -cne '测试空间' -or
    $spaces[1].name -cne '主项目' -or $spaces[1].repos.Count -ne 1 -or $spaces[1].tabs.Count -or
    !$spaces[1].start_empty -or $spaces[0].start_empty -or $spaces[0].color -ne 0x8c59d8 -or
    $spaces[1].color -ne 0xc9791b -or $spaces[1].clone_dir -cne "$dir\目标 文件夹") {throw 'Unexpected profile metadata or activation'}
if (Test-Path -LiteralPath "$dir\目标 文件夹") {throw 'A suggested destination created a directory'}
if ((Get-Content "$dir\events.tsv"|Where-Object {$_ -match '\t(write-|clone-complete|connect-failed|init-complete)'})) {throw 'Unexpected repository action'}
if ((git.exe -C "$dir\main" status --porcelain) -or $LASTEXITCODE) {throw 'The sample changed'}
Write-Host "PASS $($steps.Count) workspace profile steps covering ordering, color, folder, cancellation, duplicate rejection, switching and restart"
