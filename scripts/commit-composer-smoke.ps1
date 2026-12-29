#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'local','已暂存','提交已暂存的修改','expect=commit-message','expect=run-action',
    'text=修复中文选区','commit-template','compose-pick-1','expect=compose-apply','compose-cancel',
    'commit-reuse','compose-pick-0','compose-apply','event=1,commit-draft-updated',
    'right=commit-message','input-undo','commit-guide','expect=compose-scope','compose-type-1',
    'compose-scope','text=ui','compose-body','text=保留中文正文','key=13','text=处理第二行',
    'compose-breaking','text=修改字段名称','compose-issue','text=#117',
    'compose-apply','event=2,commit-draft-updated','cancel-action',
    '提交已暂存的修改','expect=commit-message','expect=run-action','commit-signoff','size=910x600',
    'expect=run-action','run-action','event=1,write-ok','event=2,history-complete'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $steps -NoCapture -ReportDirectory
function Read-ComposerSample([string[]]$Arguments) {
    $info=[Diagnostics.ProcessStartInfo]::new((Get-Command git.exe -CommandType Application |Select-Object -First 1).Source)
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $info.WorkingDirectory="$dir\main"
    $info.RedirectStandardOutput=$true
    $info.StandardOutputEncoding=[Text.UTF8Encoding]::new($false,$true)
    $info.ArgumentList.Add('--no-optional-locks')
    foreach($name in $Arguments){$info.ArgumentList.Add($name)}
    $process=[Diagnostics.Process]::Start($info)
    try{
        $text=$process.StandardOutput.ReadToEnd()
        $process.WaitForExit()
        if ($process.ExitCode){throw 'Unable to inspect the disposable repository'}
        return $text.Replace([string][char]13,'').TrimEnd()
    }finally{$process.Dispose()}
}
$actual=Read-ComposerSample @('show','-s','--format=%B','HEAD')
$expected=@'
fix(ui)!: 修复中文选区

保留中文正文
处理第二行

BREAKING CHANGE: 修改字段名称

Closed #117
'@
$expected=$expected.Replace([string][char]13,'').TrimEnd()
if ($actual -cnotmatch ('^'+[regex]::Escape($expected)+'\n{1,2}Signed-off-by: UI Test <ui@example\.invalid>$')) {throw "Unexpected test message $actual"}
$staged=@('fn main() {','    example();','}') -join [char]10
if ((Read-ComposerSample @('rev-list','--count','HEAD')) -ne '2' -or
    (Read-ComposerSample @('show','HEAD:main.rs')) -cne $staged -or
    (Read-ComposerSample @('diff','--cached','--name-only')) -or
    (Read-ComposerSample @('diff','--name-only')) -cne 'main.rs' -or
    !([IO.File]::ReadAllText("$dir\main\main.rs").Contains('new_line();')) -or
    [IO.File]::ReadAllText("$dir\main\新文件.txt") -cne 'user-created') {throw 'Commit changed unstaged, untracked or unexpected files'}
foreach ($file in 'data\session.json','events.tsv'){
    if ([IO.File]::ReadAllText("$dir\$file") -match '中文选区|处理第二行|字段名称|ui@example\.invalid') {throw 'Commit text in telemetry or session'}
}
Write-Host "PASS $($steps.Count) steps for templates, history, undo, conventional draft, sign-off and exact staged content"
