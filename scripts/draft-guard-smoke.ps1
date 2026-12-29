#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$base=@('local','已暂存','提交已暂存的修改','expect=run-action','text=只在内存的提交草稿','key=13','key=13','text=中文正文')
$steps=$base+@(
    'request-close','event=1,closing-with-drafts','expect=draft-quit','expect=draft-copy','key=13','expect=draft-quit',
    'draft-return','expect=commit-message','cancel-action','side-group-0','double=wt-1','event=2,history-complete','right=tab-0','tab-close',
    'absent=tab-1','key=112','text=查看会话提交草稿','key=13','expect=draft-copy','absent=draft-quit','key=27',
    'request-close','event=2,closing-with-drafts','expect=draft-quit','key=27','right=tab-0','tab-reopen',
    'event=3,history-complete','local','已暂存','提交已暂存的修改','expect=run-action',
    'slow-commit','run-action','wait-slow-commit','expect=commit-frozen','absent=commit-message',
    'text=不能覆盖已经确认的说明','request-close','expect=commit-frozen','event=1,write-ok','event=4,history-complete',
    'absent=commit-message','absent=draft-quit'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -RustExe $RustExe -Steps $steps -NoCapture -ReportDirectory
$subject=git.exe -C "$dir\main" log -1 '--format=%s'
$body=git.exe -C "$dir\main" log -1 '--format=%b'
if ($subject -cne '只在内存的提交草稿' -or ($body -join ' ').Trim() -cne '中文正文') {throw 'Unapproved text reached the commit or the original draft was lost'}
if ((git.exe -C "$dir\main" rev-list --count HEAD) -ne '2' -or
    (git.exe -C "$dir\feature" rev-list --count HEAD) -ne '1') {throw 'A linked checkout was used instead of main'}
$quit=$base+@('cancel-action','request-close','expect=draft-quit','quit-drafts')
$second=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -RustExe $RustExe -Steps $quit -NoCapture -ReportDirectory
if ((git.exe -C "$second\main" rev-list --count HEAD) -ne '1') {throw 'Exit wrote a commit'}
foreach ($path in $dir,$second) {
    $files=(Get-Content "$path\data\session.json" -Raw)+(Get-Content "$path\events.tsv" -Raw)
    if ($files -match '只在内存|中文正文|不能覆盖') {throw 'Private draft reached session metadata or trace'}
}
Write-Host "PASS $($steps.Count+$quit.Count) draft preservation, restart warning, inactive tab, slow commit and explicit close checks"
