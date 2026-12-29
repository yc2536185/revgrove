#Requires -Version 7.2
[CmdletBinding()]
param([Parameter(Mandatory)][string]$RustExe)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$sha=(Get-FileHash -LiteralPath $RustExe).Hash
$r=& "$PSScriptRoot\measure-checkout.ps1" -RustExe $RustExe -ExpectedExeSha256 $sha -Variant Rust -Rounds 2 -Scenario Small,CRLF,Dirty,Blocked,Occupied
if ($r.Verified -ne 8 -or $r.Images.Rust -cne $sha) {throw 'Incomplete double-click regression.'}
Write-Host 'PASS six real branch transitions, one blocked overwrite and one occupied worktree'
