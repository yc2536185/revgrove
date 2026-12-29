#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
# No real inference process or service. The port is allocated and owned by
# this test. No credentials, real repositories or external transports.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!('LocalModelProbe' -as [type])) {Add-Type -Path "$PSScriptRoot\LocalModelProbe.cs"}
$server=[LocalModelProbe]::new()
try {
    $base=@('local','已暂存','提交已暂存的修改','expect=run-action','commit-model','expect=model-prepare')
    $inputFields=@("text=$($server.Port)",'key=9','text=isolated-test','key=9','text=仅测试中文','model-prepare','event=1,draft-local-preview')
    $steps=$base+$inputFields+@(
        'expect=model-send','key=13','expect=model-send','absent=model-apply',
        'model-send','event=1,draft-local-ready','expect=model-apply','key=13','expect=model-apply',
        'model-change','model-patch','model-prepare','event=2,draft-local-preview','model-send',
        'event=1,draft-local-refused','absent=model-apply','model-send','event=2,draft-local-refused',
        'absent=model-apply','model-send','event=2,draft-local-ready','model-apply','event=1,draft-local-applied',
        'expect=commit-message','right=commit-message','expect=input-undo','key=27','size=930x631',
        'run-action','event=1,write-ok','event=2,history-complete'
    )
    $dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -RustExe $RustExe -Steps $steps -NoCapture -ReportDirectory
    if ($server.Error -or $server.Bodies.Count -ne 4) { throw "Unexpected request sequence $($server.Error)" }
    foreach ($i in 0..3) {
        $wire=$server.Bodies[$i]
        $message=$wire|ConvertFrom-Json
        if ($message.model -cne 'isolated-test' -or $message.stream -or $message.messages.Count -ne 2 -or
            $message.messages[0].role -cne 'system' -or $message.messages[1].role -cne 'user') {throw 'Unsupported model parameters'}
        $prompt=$message.messages[1].content
        if (!$prompt.Contains('main.rs') -or !$prompt.Contains('仅测试中文') -or
            $prompt.Contains('新文件.txt') -or $prompt.Contains('new_line') -or $prompt.Contains('another') -or
            $prompt.Contains('user-created') -or $prompt.Contains('example();') -ne ($i -gt 0) -or $wire.Contains('ui-inspect')) {
            throw "Incorrect staged request scope at request $i"
        }
    }
    $log=Get-Content "$dir\events.tsv" -Raw
    $saved=Get-Content "$dir\data\session.json" -Raw
    foreach ($s in 'isolated-test','仅测试中文','测试草稿','example();') {
        if ($log.Contains($s) -or $saved.Contains($s)) {throw 'Prompt, model or draft in settings/diagnostics'}
    }
    if ([regex]::Matches($log,'\twrite-ok').Count -ne 1 -or $log -match '\twrite-error') {throw 'Unexpected write'}
    if ((git.exe -C "$dir\main" log -1 '--format=%s') -cne 'fix(ui): 测试草稿') {throw 'Draft did not reach the independently confirmed commit'}
    if ((git.exe -C "$dir\main" show HEAD:main.rs|Out-String) -match 'another|new_line') {throw 'Unstaged contents reached commit'}
    $changed=$base+$inputFields+@('replace-test-index','model-send','event=1,draft-local-refused','absent=model-apply','model-close','cancel-action')
    $stale=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -RustExe $RustExe -Steps $changed -NoCapture -ReportDirectory
    $cancel=$base+$inputFields+@('key=27','expect=run-action','absent=model-send','cancel-action')
    $cancelled=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -RustExe $RustExe -Steps $cancel -NoCapture -ReportDirectory
    if ($server.Bodies.Count -ne 4 -or $server.Error) {throw 'Cancellation or stale review issued a request'}
    foreach ($path in $stale,$cancelled) {
        if ((Get-Content "$path\events.tsv" -Raw) -match '\twrite-') { throw 'Preview or failure triggered Git writes' }
        if ((git.exe -C "$path\main" rev-list --count HEAD) -ne '1') {throw 'Unexpected commit count'}
    }
    Write-Host "PASS $($steps.Count+$changed.Count+$cancel.Count) local model checks with isolated loopback, four confirmed requests, no redirect and exact staged scope"
} finally { $server.Dispose() }
