#Requires -Version 7.2
# Read the four phases emitted by crates/git/examples/multi_repo.rs.
# Never use the deliberately failed or recovered operations for timing.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$meta=Get-Content -Raw -LiteralPath (Join-Path $Directory 'metadata.json') | ConvertFrom-Json -AsHashtable
$summary=@(Import-Csv -LiteralPath (Join-Path $Directory 'summary.csv'))
$samples=@(Import-Csv -LiteralPath (Join-Path $Directory 'samples.csv'))
if ($meta.Runs -ne 3 -or $meta.Independent -ne 24 -or $meta.Linked -ne 6 -or $meta.Workers -ne 4 -or
    $summary.Count -ne 12 -or $samples.Count -ne 360) {throw 'Unexpected multi-repository workload'}
function Read-RepoMilliseconds([string]$Text) {
    $value=0.0
    if (![double]::TryParse($Text,[Globalization.NumberStyles]::Float,[Globalization.CultureInfo]::InvariantCulture,[ref]$value) -or
        ![double]::IsFinite($value) -or $value -lt 0) {throw 'Invalid multi-repository timing'}
    $value
}
foreach ($phase in 'clean','external','fault','recovery'){
    $runs=if ($phase -eq 'external'){1..3}else{0}
    foreach ($round in $runs){
        foreach ($mode in 'overview','cached'){
            $key="$phase $round $mode"
            $same={ $_.phase -ceq $phase -and $_.run -ceq [string]$round -and $_.mode -ceq $mode }
            $row=@($summary | Where-Object $same)
            $items=@($samples | Where-Object $same)
            if ($row.Count -ne 1 -or $items.Count -ne 30){throw "Missing or duplicate group $key"}
            $row=$row[0]
            $counts=@{Clean=0; Dirty=0; Failed=0}
            $seen=[Collections.Generic.HashSet[int]]::new()
            $elapsed=@(foreach($item in $items) {
                $slot=[int]$item.slot
                if ($slot -lt 0 -or $slot -gt 29 -or $item.slot -cne [string]$slot -or !$seen.Add($slot) -or
                    $item.worker -notmatch '^[0-3]$') {throw "Invalid worker or duplicate repository slot in $key"}
                $want=if($phase -eq 'fault' -and $slot -in 8,16){'Failed'}
                    elseif ($phase -ne 'clean' -and (($slot -ge 6 -and $slot -le 14) -or $slot -ge 24)) {'Dirty'}
                    else {'Clean'}
                $errorType=if ($want -eq 'Failed'){'Git'}else{''}
                if ($item.state -cne $want -or $item.error -cne $errorType){throw "Unexpected state in $key at $slot"}
                $counts[$want]++
                Read-RepoMilliseconds $item.latency_ms
            }) | Sort-Object
            if ($row.peak -notmatch '^[1-4]$' -or $row.clean -cne [string]$counts.Clean -or
                $row.dirty -cne [string]$counts.Dirty -or $row.errors -cne [string]$counts.Failed -or
                (Read-RepoMilliseconds $row.p50_ms) -ne $elapsed[14] -or
                (Read-RepoMilliseconds $row.p95_ms) -ne $elapsed[28] -or
                (Read-RepoMilliseconds $row.max_ms) -ne $elapsed[29] -or
                (Read-RepoMilliseconds $row.wall_ms) -lt $elapsed[29]) {throw "Summary and samples differ for $key"}
        }
    }
}
[pscustomobject]@{Summary=$summary;SampleCount=$samples.Count;FaultSlots=@(8,16);RecoveryVerified=$true}
