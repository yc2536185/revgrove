#Requires -Version 7.2
# No live window, Git operation or repository creation is needed here.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
. "$PSScriptRoot\checkout-fixture.ps1"
. "$PSScriptRoot\checkout-benchmark-window.ps1"

function Assert-HistoryFrame([int]$Expected, [string[]]$Log) {
    if ((Get-BenchHistoryFrame $Log) -ne $Expected) {
        throw "Unexpected readiness after $($Log -join ', ')"
    }
}

Assert-HistoryFrame -1 @()
Assert-HistoryFrame -1 @('history-complete')
$initial=@('window-created','repository-open','history-complete')
Assert-HistoryFrame 2 $initial
Assert-HistoryFrame -1 ($initial+'write-ok')
Assert-HistoryFrame -1 ($initial+'repository-open')
Assert-HistoryFrame -1 ($initial+'watch-full'+'history-complete')
$reload=$initial+'write-ok'+'repository-open'+'history-complete'+'watch-full'
Assert-HistoryFrame -1 $reload
Assert-HistoryFrame -1 ($reload+'repository-open')
Assert-HistoryFrame 8 ($reload+'repository-open'+'history-complete'+'diff-ready')

$id=[guid]::NewGuid().ToString('N')
$disk=[IO.Path]::GetPathRoot($PSScriptRoot)
$short=Get-CheckoutScratchRoot $disk $id @('Occupied')
if ((Split-Path $short -Leaf) -cne "sg-checkout-bench-$id") {throw 'Unnecessary path shortening.'}
$long=Join-Path $disk ('x'*86)
$compact=Get-CheckoutScratchRoot $long $id @('Small','Occupied')
if ((Split-Path $compact -Parent) -cne $long -or
    (Split-Path $compact -Leaf) -cne ('rg-'+$id.Substring(0,16)) -or
    (Join-Path $compact "checkout-$id\.git\worktrees\checkout-$id-occupied\config.worktree.lock").Length -ge 260) {
    throw 'Unsafe occupied checkout path.'
}
try {
    $null=Get-CheckoutScratchRoot (Join-Path $disk ('x'*151)) $id @('Occupied')
    throw 'Oversized sample accepted.'
} catch {
    if ($_.Exception.Message -notlike '*shorter -ScratchParent*') {throw}
}
Write-Host 'PASS 9 history transitions and 3 scratch path checks.'
