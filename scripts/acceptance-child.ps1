#Requires -Version 7.2
# The private child may inherit an OEM console encoding even when its parent
# reads redirected streams as UTF-8. Set both sides before the first log line.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[a-z0-9-]+-smoke\.ps1$')][string]$CaseFile,
    [Parameter(Mandatory)][string]$RustExe,
    [Parameter(Mandatory)][string]$OptionsJson
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
# The parent starts no scenario until its process tree is contained.
# A parent that dies before assigning this worker closes the pipe instead.
if (![Console]::IsInputRedirected -or [Console]::ReadLine() -cne 'revgrove-acceptance-start') {
    throw 'Acceptance worker was not admitted by the runner'
}
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
$OutputEncoding=[Console]::OutputEncoding
Write-Output '窗口记录 · UTF-8'
$options=ConvertFrom-Json -InputObject $OptionsJson -AsHashtable
& (Join-Path $PSScriptRoot $CaseFile) -RustExe $RustExe @options
