#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
# The five-row commit editor moves by four logical lines with one overlap.
# Verify the resulting UTF-8 commit object, not just a change in focus.
$lines=@('多行说明','','第一行','第2行','短','第四行','第五行','第六行','第七行','第八行','第九行')
$steps=@('local','已暂存','提交已暂存的修改','expect=run-action','expect=commit-message')
for($i=0;$i -lt $lines.Length;$i++) {
    if ($i -gt 0){$steps+='key=13'}
    if ($lines[$i]){$steps+='text='+$lines[$i]}
}
$steps+=@('key=33','key=35','text=甲','key=33','key=35','text=乙','key=34','key=35','text=丙',
          'key=34','key=35','text=丁','expect=run-action','run-action','event=1,write-ok','event=2,history-complete')
$dir=& "$PSScriptRoot\ui-inspect.ps1" -Sample edits -Steps $steps -NoCapture -RustExe $RustExe -ReportDirectory
$lines[6]+='甲丙'
$lines[2]+='乙'
$lines[10]+='丁'
$message=git.exe -C "$dir\main" log -1 '--format=%B'
if ($LASTEXITCODE -or ($message -join [char]10).TrimEnd() -cne ($lines -join [char]10)) {
    throw "Wrong line or text in commit, observed $($message -join '|')"
}
if ((git.exe -C "$dir\main" rev-list --count HEAD) -ne 2 -or
    (git.exe -C "$dir\feature" rev-list --count HEAD) -ne 1) {throw 'Unexpected second write or wrong target'}
if (((Get-Content -Raw "$dir\data\session.json")+(Get-Content -Raw "$dir\events.tsv")) -match '多行说明|甲丙'){
    throw 'Commit body reached session metadata'
}
Write-Host "PASS $($steps.Count) multiline editing checks and exact contents of the resulting commit"
