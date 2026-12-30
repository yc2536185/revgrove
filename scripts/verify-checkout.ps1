#Requires -Version 7.2
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory,[string]$ExpectedExeSha256,[switch]$Full)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$dir=(Resolve-Path -LiteralPath $Directory).ProviderPath
. "$PSScriptRoot\checkout-fixture.ps1"
$meta=Get-Content -LiteralPath "$dir\run.json" -Raw|ConvertFrom-Json -AsHashtable
if (!$meta.Passed -or $meta.Id -cne (Split-Path -Leaf $dir) -or $meta.RoundsSha256 -cne
    (Get-FileHash -LiteralPath "$dir\rounds.jsonl").Hash) {throw 'Incomplete or changed checkout measurement.'}
if ($ExpectedExeSha256 -and $meta.Images.Rust -cne $ExpectedExeSha256) {throw 'Wrong release executable.'}
if ($Full -and ($meta.Rounds -lt 6 -or $meta.Variants.Count -ne 4 -or $meta.Scenarios.Count -ne 10 -or
    (Compare-Object @('Original','Previous','Rust','Git') $meta.Variants) -or
    (Compare-Object @('Identical','Small','Bulk','Deep','CRLF','Large','Untracked','Dirty','Blocked','Occupied') $meta.Scenarios))) {throw 'Incomplete comparison suite.'}
if ($meta.Variants -contains 'Previous') {
    . "$PSScriptRoot\release-baselines.ps1"
    if ($meta.Images.Previous -cne (Get-SgReleaseDigest '0.4.3')) {throw 'Wrong predecessor.'}
}
if ($meta.Rounds -notin (1..40) -or !$meta.Scenarios.Count -or !$meta.Variants.Count -or
    $meta.Scenarios.Count -ne @($meta.Scenarios|Sort-Object -Unique).Count -or
    $meta.Variants.Count -ne @($meta.Variants|Sort-Object -Unique).Count -or
    @($meta.Variants|Where-Object {$_ -cnotin 'Rust','Previous','Original','Git'}).Count -or
    @($meta.Scenarios|Where-Object {$_ -cnotin 'Identical','Small','Bulk','Deep','CRLF','Large','Untracked','Dirty','Blocked','Occupied'}).Count) {
    throw 'Invalid scenario or image manifest.'
}
$inputs=Get-CheckoutInputs
if ($meta.Inputs.Count -ne $inputs.Count) {throw 'Incorrect number of driver inputs.'}
foreach ($item in $inputs.GetEnumerator()) {
    if ($meta.Inputs[$item.Key] -cne $item.Value) {throw "Input changed $($item.Key)"}
}
if ($meta.DelayPerGitMs -and (Get-FileHash -LiteralPath "$dir\git.exe").Hash -cne $meta.DelayProxySha256) {
    throw 'Delay driver changed.'
}
$lines=@(Get-Content -LiteralPath "$dir\rounds.jsonl"|ForEach-Object {$_|ConvertFrom-Json -AsHashtable})
$state=@{}
function Test-SameState([string]$Scenario,$Snapshot,[string]$Branch) {
    $key="$Scenario-$Branch"
    if ($Snapshot.Head -cnotmatch '^[0-9a-f]{40}$' -or $Snapshot.Branch -cne $Branch -or
        $Snapshot.Index -cnotmatch '^[A-F0-9]{64}$' -or $Snapshot.BytesDigest -cnotmatch '^[A-F0-9]{64}$' -or
        $Snapshot.Files -lt 258) {throw "Incomplete $key snapshot."}
    $sig="$($Snapshot.Head)/$($Snapshot.Index)/$($Snapshot.BytesDigest)/$($Snapshot.Files)"
    if ($state.ContainsKey($key) -and $state[$key] -cne $sig) {throw "Different $key states across rounds or programs."}
    $state[$key]=$sig
}
function Get-CheckoutStatistics($Values) {
    [double[]]$sorted=@($Values|Where-Object {$null -ne $_}|Sort-Object)
    $n=$sorted.Length
    if (!$n) {return $null}
    $median=($sorted[[math]::Floor(($n-1)/2)]+$sorted[[math]::Floor($n/2)])/2
    [ordered]@{N=$n;Median=[math]::Round($median,3);P95=$sorted[[math]::Ceiling(0.95*$n)-1];Max=$sorted[$n-1]}
}
function Get-CheckedTime($Value) {
    if ($null -ne $Value -and "$Value") {
        if ($Value -is [datetime]) {return $Value.ToUniversalTime()}
        [DateTimeOffset]::Parse($Value,[Globalization.CultureInfo]::InvariantCulture).UtcDateTime
    }
}
$verified=0
$summary=foreach ($case in $meta.Scenarios) {
    $expected=switch($case){'Blocked'{'Blocked'}'Occupied'{'Occupied'}default{'Success'}}
    $number=if ($expected -eq 'Success') {$meta.Rounds} else {1}
    foreach ($program in $meta.Variants) {
        $group=@($lines|Where-Object {$_.Scenario -ceq $case -and $_.Variant -ceq $program})
        if ($group.Count -ne $number) {throw "Missing measured rounds $case $program"}
        foreach ($name in Get-CheckoutEvidenceNames $program) {
            $file="$case-$program/$name"
            if ((Get-FileHash -LiteralPath (Join-Path $dir $file)).Hash -cne $meta.Evidence[$file]) {throw "Trace changed $file"}
        }
        if ($program -eq 'Original') {
            $folder="$dir\$case-Original\reference-private"
            $observations=Get-Content -LiteralPath "$folder\reference.json" -Raw|ConvertFrom-Json -AsHashtable
            $usedGit=if ($meta.DelayPerGitMs) {$meta.DelayProxySha256} else {$meta.Images.Git}
            if (!$observations.Passed -or !$observations.Close.Passed -or $observations.Results.Count -ne $number -or
                $observations.Version -cne '2026.26+50d7101d461be04c6871f8fbe9a2ed53c7633689' -or
                $observations.GitHash -cne $usedGit -or $observations.Images['SourceGit.exe'] -cne $meta.Images.Original -or
                (Get-FileHash -LiteralPath "$folder\app\SourceGit.exe").Hash -cne $meta.Images.Original -or
                $observations.TraceSha256 -cne $meta.Evidence["$case-Original/reference-private/git.trace.jsonl"]) {
                throw 'Inconsistent reference process.'
            }
        }
        if ($program -in 'Rust','Previous') {
            if ((Get-FileHash -LiteralPath "$dir\$case-$program\revgrove.exe").Hash -cne $meta.Images[$program]) {throw 'Different measured program.'}
        }
        for ($i=0;$i -lt $number;$i++) {
            $r=$group[$i]
            $from,$to=if ($i%2) {'B','A'} else {'A','B'}
            $target=if ($expected -ceq 'Success') {$to} else {$from}
            if ($r.Round -ne $i+1 -or $r.First -ne ($i -eq 0) -or $r.From -cne $from -or $r.To -cne $to -or $r.Result -cne $expected) {throw "Transition mismatch $case $program"}
            Test-SameState $case $r.Before $from
            Test-SameState $case $r.State $target
            $trace=$r.Details
            if ($trace.Round -ne $r.Round -or $trace.Result -cne $expected -or $trace.From -cne $from -or $trace.To -cne $to) {
                throw 'Inconsistent gesture details.'
            }
            if ($program -eq 'Original') {
                $refRow=$observations.Results[$i]
                if ($trace.TriggerUtc -ne $refRow.TriggerUtc -or $trace.ReadyUtc -ne $refRow.ReadyUtc -or
                    $trace.GitExitUtc -ne $refRow.GitExitUtc -or $trace.GitStartUtc -ne $refRow.GitStartUtc -or
                    $trace.Result -cne $refRow.Result -or $trace.HeadBranch -cne $target -or
                    ($expected -eq 'Success' -and ($trace.RefreshSids.Count -lt 3 -or $trace.GitExitCode -ne 0))) {
                    throw "Invalid upstream checkout result for $case"
                }
            }
            if ($program -in 'Rust','Previous' -and (
                ($expected -eq 'Success' -and $trace.CommandsByName['switch'] -ne 1) -or
                ($expected -ne 'Success' -and ($trace.GitStartUtc -or $trace.CommandsByName['switch'])))) {
                throw 'Incorrect Git switch count.'
            }
            if ($program -eq 'Rust' -and $expected -eq 'Success') {
                $run=$trace.Metrics[-1]
                if ($run.outcome -cne 'switched' -or $run.stages_us.switching -le 0 -or
                    $run.affected -ne $r.Changed -or $run.verified_paths -ne $run.affected -or $run.commands -lt 1 -or
                    ($case -in 'Dirty','Untracked' -and !$trace.ConfirmUtc) -or
                    ($case -notin 'Dirty','Untracked' -and $run.mode -cne 'direct')) {
                    throw "Incomplete Rust operation evidence for $case"
                }
            }
            $t=@{}
            foreach ($f in 'TriggerUtc','CanConfirmUtc','ConfirmUtc','GitStartUtc','GitExitUtc','ReadyUtc') {
                $t[$f]=Get-CheckedTime $trace[$f]
            }
            if (!$t.TriggerUtc -or !$t.ReadyUtc -or $t.ReadyUtc -le $t.TriggerUtc -or
                [bool]$t.ConfirmUtc -ne [bool]$t.CanConfirmUtc -or [bool]$t.GitStartUtc -ne [bool]$t.GitExitUtc -or
                ($expected -eq 'Success' -and (!$t.GitStartUtc -or $r.State.Head -ceq $r.Before.Head)) -or
                ($expected -eq 'Success' -and $program -eq 'Previous' -and !$t.CanConfirmUtc) -or
                ($expected -eq 'Success' -and $program -eq 'Rust' -and !$trace.Metrics.Count) -or
                ($program -eq 'Rust' -and $case -notin 'Dirty','Untracked' -and $t.ConfirmUtc)) {throw "Missing or unexpected event for $case $program"}
            $last=$t.TriggerUtc
            foreach ($f in 'CanConfirmUtc','ConfirmUtc','GitStartUtc','GitExitUtc','ReadyUtc') {
                if ($t[$f]) {
                    if ($t[$f] -lt $last) {throw "Out of order event $f"}
                    $last=$t[$f]
                }
            }
            foreach ($pair in @(
                'TriggerToConfirmableMs TriggerUtc CanConfirmUtc','ConfirmationWaitMs CanConfirmUtc ConfirmUtc',
                'ConfirmToGitExitMs ConfirmUtc GitExitUtc','TriggerToGitMs TriggerUtc GitStartUtc',
                'GitMs GitStartUtc GitExitUtc','GitToReadyMs GitExitUtc ReadyUtc','TotalMs TriggerUtc ReadyUtc'
            )) {
                $k,$a,$b=$pair.Split(' ')
                if ($t[$a] -and $t[$b]) {
                    if ($null -eq $r[$k] -or [math]::Abs(($t[$b]-$t[$a]).TotalMilliseconds-$r[$k]) -gt 0.002) {throw "Incorrect duration $k"}
                } elseif ($null -ne $r[$k]) {throw "Orphan duration $k"}
            }
            if ($r.ActiveMs -le 0 -or [math]::Abs($r.TotalMs-[double]$r.ConfirmationWaitMs-$r.ActiveMs) -gt 0.002) {throw 'Inconsistent active duration.'}
            $verified++
        }
        $values=[ordered]@{}
        foreach ($metric in 'ActiveMs','TotalMs','TriggerToConfirmableMs','ConfirmationWaitMs','ConfirmToGitExitMs','TriggerToGitMs','GitMs','GitToReadyMs') {
            $values[$metric]=Get-CheckoutStatistics @($group|Select-Object -Skip 1|ForEach-Object {$_[$metric]})
        }
        $first=[ordered]@{}
        foreach ($k in $values.Keys) {$first[$k]=$group[0][$k]}
        [ordered]@{Scenario=$case;Program=$program;Result=$expected;First=$first;Repeat=$values}
    }
}
if ($verified -ne $lines.Count) {throw 'Unaccounted checkout samples.'}
[pscustomobject]@{Verified=$verified;Id=$meta.Id;Images=$meta.Images;Transport=$meta.Transport;DelayPerGitMs=$meta.DelayPerGitMs
    RoundsSha256=$meta.RoundsSha256;Summary=@($summary)}
