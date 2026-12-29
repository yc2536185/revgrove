#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$base=@('local','已暂存','提交已暂存的修改','expect=run-action')
# Do not require a valid preview. Incomplete form fields are user content too.
$partial=$base+@(
    'commit-guide','compose-body','text=未应用的规范说明','key=13','text=正文第二行','absent=compose-apply',
    'request-close','event=1,composer-close-guard','expect=compose-stay','absent=compose-keep',
    'key=13','expect=compose-stay','request-close','expect=compose-stay','key=27',
    'expect=compose-title','text=追加','compose-title','text=校验助手输入','expect=compose-apply',
    'size=916x610','request-close','event=2,composer-close-guard','expect=compose-keep','compose-keep',
    'event=1,commit-draft-updated','expect=run-action','absent=compose-body',
    'run-action','event=1,write-ok','event=2,history-complete'
)
$p=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -RustExe $RustExe -Steps $partial -NoCapture -ReportDirectory
$subject=git.exe -C "$p\main" log -1 '--format=%s'
$body=(git.exe -C "$p\main" log -1 '--format=%b') -join '|'
if ($subject -cne 'feat: 校验助手输入' -or $body.TrimEnd('|') -cne '未应用的规范说明|正文第二行追加') {throw "Incomplete composer changes or focus lost in $p"}
# Cancel re-enters the form; a separate abandon is required. A pre-existing
# draft must still have its own close prompt after abandoning the helper.
$old=$base+@(
    'text=保留原草稿','commit-guide','compose-body','text=不同的正文','compose-cancel',
    'event=1,composer-close-guard','compose-stay','expect=compose-body',
    'key=27','event=2,composer-close-guard','hold-discard-during-close','expect=compose-discard',
    'compose-discard','event=1,composer-discard','expect=draft-quit','draft-return',
    'expect=commit-message','run-action','event=1,write-ok','event=2,history-complete'
)
$o=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -RustExe $RustExe -Steps $old -NoCapture -ReportDirectory
if ((git.exe -C "$o\main" log -1 '--format=%s') -cne '保留原草稿' -or (git.exe -C "$o\main" log -1 '--format=%b'|Out-String).Trim()) {throw "Old draft changed in $o"}
$notes=$base+@('commit-model','model-notes','text=本机待补充的说明','request-close','expect=draft-copy',
    'expect=draft-quit','key=27','expect=model-notes','request-close','expect=draft-quit','quit-drafts')
$n=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -RustExe $RustExe -Steps $notes -NoCapture -ReportDirectory
if ((Get-Content "$n\events.tsv" -Raw) -match '\t(draft-local-request|write-)' -or (git.exe -C "$n\main" rev-list --count HEAD) -ne '1') {throw 'Closing the notes contacted a model or wrote a commit'}
foreach ($dir in $p,$o,$n) {
    $text=(Get-Content "$dir\data\session.json" -Raw)+(Get-Content "$dir\events.tsv" -Raw)
    if ($text -match '正文第二行|未应用的规范说明|保留原草稿|本机待补充的说明') {throw 'User text persisted in traces or session files'}
}
Write-Host "PASS $($partial.Count+$old.Count+$notes.Count) incomplete helper, focus, cancellation, existing draft and model note checks"
