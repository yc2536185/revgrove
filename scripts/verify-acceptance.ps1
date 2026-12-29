#Requires -Version 7.2
# Use this reader independently of the scheduler and before consuming any result.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ReportPath,
    [string]$ExpectedExeSha256,
    [switch]$RequireFull
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
. "$PSScriptRoot\acceptance-proof.ps1"
. "$PSScriptRoot\release-baselines.ps1"
$path=(Resolve-Path -LiteralPath $ReportPath).ProviderPath
$folder=Split-Path $path
if ((Split-Path $path -Leaf) -cne 'report.json') {throw 'Expected a sealed Windows report.'}
$key=Get-RgKey $folder
$lease=[IO.File]::Open("$folder\run.lock",'Open','ReadWrite','None')
try {
    $manifest=Read-RgRecord $folder manifest $key
    $report=Read-RgRecord $folder report $key
    $request=$manifest.Context.Request
    $cases=@(Get-RgCaseSet $request)
    $current=Get-RgInputs $request $cases
    Test-RgFrozen $manifest.Context $current
    Import-RgWorker $current.Inputs
    $audit=Test-RgLedger $folder $manifest $report -Final
    if ($ExpectedExeSha256 -and $ExpectedExeSha256 -cne $report.SHA256) {throw 'Wrong verified executable.'}
    if ($RequireFull) {
        $all=@(& "$PSScriptRoot\window-matrix.ps1" -PreviousExe checked -GitWithLfs checked)
        if (!$request.PreviousExe -or !$request.GitWithLfs -or $cases.Count -ne $all.Count -or
            ($cases.Label -join '|') -cne ($all.Label -join '|')) {throw 'A full release requires every Windows scenario.'}
    }
    $count=0
    $utf8=[Text.UTF8Encoding]::new($false,$true)
    for($i=0;$i -lt $cases.Count;$i++) {
        $row=$report.Results[$i]
        $expected=$cases[$i]
        $receipt=$audit.Latest[$row.Name]
        if ($row.Name -cne $expected.Label -or $row.Group -cne $expected.Group -or
            $receipt.Id -cne $row.AttemptId -or $receipt.Status -cne 'Passed' -or $row.ExitCode -ne 0 -or
            $row.Flaky -ne $audit.Failures.ContainsKey($row.Name) -or
            (($row.Disposition -ceq 'Reused') -ne ($receipt.Round -lt $report.Round))) {throw 'Invalid attempt or case order.'}
        $raw=[IO.File]::ReadAllText((Join-Path $folder ($row.Name+'.log')),$utf8)
        if (!$raw.Contains('窗口记录 · UTF-8') -or $raw.Contains([char]0xfffd)) {throw "Incomplete log for $($row.Name)"}
        $count++
    }
    $summary=[ordered]@{
        ExecutionId=$report.ExecutionId;ManifestSha256=$report.ManifestSha256
        Round=$report.Round;Passed=$report.Passed;Completed=$count;Reused=$report.Reused
        Executed=$report.Executed;Retried=$report.Retried;Invalidated=$report.Invalidated
        FailedAttempts=@($report.Attempts|Where-Object Status -eq 'Failed').Count
        InterruptedAttempts=@($report.Attempts|Where-Object Status -eq 'Interrupted').Count
        Flaky=@($report.Results|Where-Object Flaky|ForEach-Object Name)
        Attempts=$report.Attempts.Count;SHA256=$report.SHA256
        ReportSha256=(Get-FileHash -LiteralPath $path).Hash
    }
    [pscustomobject]$summary
} finally {$lease.Dispose()}
