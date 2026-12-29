#Requires -Version 7.2
# Reconcile the two migration logs and a separate adjacent-version run.
# Leave private profile contents and absolute paths out of the public record.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$WindowReport,
    [Parameter(Mandatory)][string]$AdjacentProfileReport,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][ValidatePattern('^[A-F0-9]{64}$')][string]$ExpectedExeSha256
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
. "$PSScriptRoot\release-baselines.ps1"
$prior=Get-SgPreviousVersion $Version
$migration=Get-SgReleaseDigest '0.3.0'
$previous=Get-SgReleaseDigest $prior
if ([version]$Version -lt [version]'0.4.1' -or $previous -ceq $migration -or
    $ExpectedExeSha256 -cin $previous,$migration) {throw 'Expected distinct migration, adjacent and release images'}

$matrix=Get-Content -Raw -LiteralPath $WindowReport -Encoding utf8 | ConvertFrom-Json -AsHashtable -Depth 32
$folder=Split-Path -Parent (Resolve-Path -LiteralPath $WindowReport).ProviderPath
if (![object]::Equals($true,$matrix.Passed) -or $matrix.Failed -ne 0 -or $matrix.Completed -ne $matrix.Requested -or
    $matrix.Results.Count -ne $matrix.Completed -or $matrix.Version -cne $Version -or $matrix.SHA256 -cne $ExpectedExeSha256 -or
    $matrix.Migration.Version -cne '0.3.0' -or $matrix.Migration.SHA256 -cne $migration) {
    throw 'Wrong migration baseline or incomplete matrix'
}
$null=Assert-SgReleaseImage "$folder\previous.exe" '0.3.0'
if ((Get-FileHash -LiteralPath "$folder\revgrove.exe").Hash -cne $ExpectedExeSha256 -or
    (Get-Item -LiteralPath "$folder\revgrove.exe").VersionInfo.ProductVersion -cne $Version) {
    throw 'Unexpected migration target'
}
foreach ($name in 'profile-compat','legacy-checkout') {
    $rows=@($matrix.Results|Where-Object { $_.Name -ceq $name -and $_.Group -ceq 'Workspace' })
    $log=Join-Path $folder "$name.log"
    if ($rows.Count -ne 1 -or $rows[0].ExitCode -ne 0 -or
        (Get-FileHash -LiteralPath $log).Hash -cne $rows[0].LogSHA256) {throw "Missing migration evidence for $name"}
    $ids=@(Get-Content -LiteralPath $log -Encoding utf8 | Where-Object { $_ -clike 'Profile images SHA256 *' })
    if ($ids.Count -ne 1 -or $ids[0] -cne "Profile images SHA256 $migration $ExpectedExeSha256") {
        throw "Actual profile images differ in $name"
    }
}

$path=(Resolve-Path -LiteralPath $AdjacentProfileReport).ProviderPath
$digest=(Get-FileHash -LiteralPath $path).Hash
$dir=Split-Path -Parent $path
$record=Get-Content -Raw -LiteralPath $path -Encoding utf8 | ConvertFrom-Json -AsHashtable -Depth 32
if (![object]::Equals($true,$record.Passed) -or $record.PreviousVersion -cne $prior -or
    $record.Previous -cne $previous -or $record.CurrentVersion -cne $Version -or
    $record.Current -cne $ExpectedExeSha256 -or $record.Windows.Count -ne 3) {
    throw "Expected a separate passed profile upgrade from v$prior to v$Version"
}
$inputs=Get-SgProfileInputs
foreach ($name in $inputs.Keys) {
    if ($inputs[$name] -cne $record.Inputs[$name] -or $inputs[$name] -cne $matrix.Inputs[$name]) {
        throw "Mismatched profile test input $name"
    }
}
$null=Assert-SgReleaseImage "$dir\revgrove.exe" $prior
if ((Get-FileHash -LiteralPath "$dir\upgrade.exe").Hash -cne $ExpectedExeSha256 -or
    (Get-FileHash -LiteralPath "$dir\session-$prior.json").Hash -cne $record.Original -or
    (Get-FileHash -LiteralPath "$dir\data\session.json").Hash -cne $record.After -or
    $record.After -ceq $record.Original) {throw 'Unexpected profile evidence files'}
$limits=@{WindowMs=3000;ExitCodeMs=8500;KernelWaitMs=30000}
foreach ($index in 0..2) {
    $window=$record.Windows[$index]
    $exit=$window.Close
    if ($window.Round -ne ($index+1) -or ![object]::Equals(($index -ne 1),$window.ReadOnly) -or
        ![object]::Equals($false,$exit.Forced) -or $exit.ExitCode -ne 0 -or
        $exit.FinalExitCode -ne 0 -or $exit.KernelResult -ne 0 -or !$exit.KernelExitUtc) {
        throw 'Unexpected profile window order, mode or exit'
    }
    foreach ($key in 'Passed','Requested','WindowReleased','ExitCodeReady','KernelSignaled','ProcessCompleted') {
        if (![object]::Equals($true,$exit[$key])) {throw "Unconfirmed profile close $key"}
    }
    foreach ($key in $limits.Keys) {
        $ms=$exit[$key]
        if (($ms -isnot [long] -and $ms -isnot [double] -and $ms -isnot [int]) -or
            ![double]::IsFinite($ms) -or $ms -lt 0 -or $ms -gt $limits[$key]) {throw "Invalid profile timing $key"}
    }
}
if ((Get-FileHash -LiteralPath $path).Hash -cne $digest) {throw 'Adjacent profile report changed'}
[ordered]@{
    Migration=[ordered]@{Version='0.3.0';SHA256=$migration}
    Adjacent=[ordered]@{
        Version=$prior;SHA256=$previous;Current=$ExpectedExeSha256;Windows=3;ReportSha256=$digest
    }
}
