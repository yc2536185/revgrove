#Requires -Version 7.2
[CmdletBinding()]
param([string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'size=920x646','theme','expect=home-clone','expect=home-init','expect=open-home',
    'welcome-import','expect=exchange-path','exchange-close','absent=exchange-start',
    'home-clone','expect=connect-url','connect-cancel','absent=connect-submit',
    'home-init','expect=connect-name','connect-cancel','absent=connect-submit',
    'scan','expect=library-save','key=27','absent=library-save','size=1500x940',
    'welcome-shortcuts','expect=prefs-close','prefs-close','absent=prefs-close'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample welcome -Steps $steps -NoCapture -ReportDirectory
$regions=Get-Content -Raw "$dir\02.layout.json" |ConvertFrom-Json -AsHashtable
$edge=0
foreach ($button in 'open-home','home-clone','home-init') {
    $rect=$regions[$button]
    if ($rect[2] -lt 140 -or $rect[3] -lt 90 -or $rect[0] - $rect[2]/2 -lt $edge) {throw "Clipped or overlapping card $button"}
    $edge=$rect[0]+$rect[2]/2
}
$session=Get-Content -Raw "$dir\data\session.json"|ConvertFrom-Json
if (!$session.light -or $session.library.spaces[0].repos.Count -or $session.library.spaces[0].tabs.Count){throw 'Appearance or empty workspace was not preserved'}
if (Get-Content "$dir\events.tsv" |Where-Object {$_ -match '\t(write-ok|repository-open)$'}) {throw 'Cancelled dialogs must not open or write a repository'}
Write-Host "PASS $($steps.Count) first-run checks including compact layout, theme, import, clone, init, scan and help"