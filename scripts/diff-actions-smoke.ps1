#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'local','expect=diff-cell-23','absent=diff-cell-0','diff-settings','diff-metadata',
    'expect=diff-cell-0','diff-metadata','absent=diff-cell-0','diff-context-10','diff-cr',
    'diff-cell-23','absent=暂存选区','diff-reset','diff-settings','跳行','text=#1','jump-go',
    'expect=diff-cell-0','diff-settings','diff-metadata','absent=diff-cell-0','diff-settings',
    'diff-cell-23','暂存选区','run-action','event=1,write-ok','event=2,history-complete'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $steps -Light -ReportDirectory -NoCapture
$root="$dir\main"
if (((git.exe -C $root show ':main.rs') -join "`n") -cne "fn main() {`n    example();`n    new_line();`n}" -or $LASTEXITCODE) {
    throw 'The folded projection did not stage exactly the chosen addition'
}
if ([IO.File]::ReadAllText("$root\main.rs") -cne "fn main() {`n    example();`n    new_line();`n    another();`n}`n") {throw 'Staging changed worktree'}
if ([IO.File]::ReadAllText("$root\新文件.txt") -cne 'user-created') {throw 'Lost untracked file'}
Write-Host "PASS $($steps.Count) private desktop steps for metadata, context, CR, raw line navigation and index scope"