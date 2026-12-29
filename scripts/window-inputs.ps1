#Requires -Version 7.2
# Include shared fixtures as well as suite entry points. Exclude local paths
# from the identifiers, so comparisons also work from a source archive.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$names=@(
    'acceptance-child.ps1','AcceptanceWorker.cs','windows-acceptance.ps1','window-inputs.ps1',
    'acceptance-proof.ps1','verify-acceptance.ps1','session-events.ps1',
    'window-matrix.ps1','history-probe.ps1','WindowProbe.cs','LocalModelProbe.cs','merge-tool-probe.rs',
    'explorer-observer.ps1','explorer-shortcut.ps1','explorer-conflict.ps1','explorer-worktree.ps1','verify-explorer.ps1',
    'verify-arke.ps1',
    'measure-checkout.ps1','verify-checkout.ps1','checkout-fixture.ps1','checkout-benchmark-window.ps1',
    'reference-checkout.ps1','reference-checkout-trace.cs','checkout-delay.rs',
    'env.ps1','ui-inspect.ps1','checkout-probe.ps1','ui-stress.ps1','release-baselines.ps1'
)
$names+=@(Get-ChildItem -LiteralPath $PSScriptRoot -Filter '*-smoke.ps1' -File | ForEach-Object Name)
$inputs=[ordered]@{}
foreach ($file in ($names|Sort-Object -Unique)) {
    $inputs["scripts/$file"]=(Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $PSScriptRoot $file)).Hash
}
$inputs
