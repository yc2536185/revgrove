#Requires -Version 7.2
# Summarize two reference replays only after checking the raw per-commit
# measurements, program, lockfile, driver source and independent run IDs.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string[]] $Reports,
    [Parameter(Mandatory)][string] $ExpectedExeSha256,
    [Parameter(Mandatory)][string] $LockSha256,
    [switch] $FullDiff
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$reference='50d7101d461be04c6871f8fbe9a2ed53c7633689'
$driver=(Get-FileHash -LiteralPath "$PSScriptRoot\main.rs").Hash
if ($Reports.Count -ne 2){throw 'Supply two distinct history replays.'}
$runs=[Collections.Generic.List[string]]::new()
$reportDigests=[Collections.Generic.List[string]]::new()
$logDigest=$null
foreach ($file in $Reports) {
    $dir=Split-Path -Parent (Resolve-Path -LiteralPath $file).ProviderPath
    $id=Split-Path $dir -Leaf
    if ($id -cnotmatch '^[a-f0-9]{32}$' -or $runs.Contains($id)) {throw 'Expected distinct history run IDs.'}
    $runs.Add($id)
    $reportDigests.Add((Get-FileHash -LiteralPath $file).Hash)
    $r=Get-Content -Raw -LiteralPath $file -Encoding utf8|ConvertFrom-Json -AsHashtable
    if (!$r.Passed -or !$r.IndexUnchanged -or $r.Head -cne $reference -or
        $r.DriverSourceSha256 -cne $driver -or $r.ExecutableSha256 -cne $ExpectedExeSha256 -or
        $r.CargoLockSha256 -cne $LockSha256 -or $r.Libraries.Count -ne 3) {
        throw 'Wrong history source, program, crate set, lockfile or checkout state.'
    }
    foreach($name in 'revgrove_git','revgrove_graph','revgrove_diff'){
        if ($r.Libraries[$name] -cnotmatch '^[0-9A-F]{64}$') {throw 'Missing history library fingerprint.'}
    }
    $path=Join-Path $dir 'replay.log'
    $digest=(Get-FileHash -LiteralPath $path).Hash
    if ($digest -cne $r.LogSha256 -or ($logDigest -and $digest -cne $logDigest)){throw 'History replay logs differ.'}
    $logDigest=$digest
    $lines=@(Get-Content -LiteralPath $path -Encoding utf8)
    if ($lines.Count -lt 45 -or $lines[-1] -cne 'PASS v2026.26 graph / original parents / Git patch bytes / split rows' -or
        ($lines[0,1,2,-2] -join '|') -cne ($r.Summary -join '|')) {throw 'Incomplete history control totals.'}
}

function Read-ReferenceTotals([string]$Line,[string[]]$Keys){
    $parts=$Line.Split(' ')
    if ($parts.Count -ne $Keys.Count){throw 'Wrong number of reference fields.'}
    $v=[ordered]@{}
    for($i=0;$i -lt $Keys.Count;$i++){
        $name=$Keys[$i]
        if ($parts[$i] -cnotmatch ('^'+$name+'=([0-9]+)$')){throw "Invalid reference field $name"}
        $v[$name]=[long]$Matches[1]
    }
    return $v
}
$graphs=foreach ($i in 0..2) {
    $order=@('Date','Topo','Topo')[$i]
    $first=$i -eq 2
    $prefix="GRAPH order=$order first=$($first.ToString().ToLowerInvariant()) "
    if (!$lines[$i].StartsWith($prefix, [StringComparison]::Ordinal)){throw 'Unexpected history ordering.'}
    $v=Read-ReferenceTotals $lines[$i].Substring($prefix.Length) ('commits merges pages seam_rows lanes edges segments cross_page_edges highlights time_pairs different_times'.Split(' '))
    $counts=if ($first){'2058/231/2057'}else{'6166/356/6521'}
    if ("$($v.commits)/$($v.merges)/$($v.edges)" -cne $counts -or $v.pages -lt 2 -or
        $v.cross_page_edges -lt 1 -or $v.highlights -lt 1 -or $v.segments -lt $v.edges -or $v.lanes -lt 1) {
        throw 'Incomplete reference graph.'
    }
    # Counted independently with git log --format="%at %ct" on the pinned
    # v2026.26 commit. Two identically incomplete traversals must also fail.
    $different=if ($first) {187} else {758}
    if ($v.time_pairs -ne $v.commits -or $v.different_times -ne $different) {
        throw 'Incomplete reference author and committer timestamps.'
    }
    $v['Order']=$order
    $v['FirstParent']=$first
    $v
}
if ($graphs[0].different_times -ne $graphs[1].different_times -or
    $graphs[2].different_times -gt $graphs[0].different_times) {
    throw 'Timestamp totals disagree between history orders or the first-parent subset.'
}
if (!$lines[-2].StartsWith('DIFF ',[StringComparison]::Ordinal)){throw 'Missing patch totals.'}
$diff=Read-ReferenceTotals $lines[-2].Substring(5) ('commits files binary merges renames deletions bytes hunks unified split added removed selected'.Split(' '))
$seen=[Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
$sums=@{files=0L;binary=0L;bytes=0L;hunks=0L;lines=0L;split=0L;added=0L;deleted=0L}
$merges=0
$roots=0
foreach ($line in $lines[3..($lines.Count-3)]) {
    if ($line -cnotmatch '^PATCH ([0-9a-f]{40}) (.+)$' -or !$seen.Add($Matches[1])) {throw 'Invalid or duplicate reference patch.'}
    $row=Read-ReferenceTotals $Matches[2] ('parents files binary bytes hunks lines split added deleted'.Split(' '))
    foreach ($key in @($sums.Keys)) {$sums[$key]+=$row[$key]}
    if ($row.parents -gt 1) {$merges++}
    if ($row.parents -eq 0) {$roots++}
}
if ($roots -ne 1 -or $merges -lt 8 -or $merges -ne $diff.merges -or !$seen.Contains($reference) -or
    $seen.Count -ne $diff.commits -or $seen.Count -lt 40 -or $diff.binary -lt 1 -or $diff.renames -lt 1 -or
    $diff.deletions -lt 1 -or $diff.selected -lt 1) {throw 'Incomplete coverage of reference patch shapes.'}
foreach ($key in $sums.Keys) {
    $name=switch($key){'lines'{'unified'}'deleted'{'removed'}default{$key}}
    if ($sums[$key] -ne $diff[$name]){throw "Reference patch totals disagree for $key"}
}
$sample=[ordered]@{
    Commit=$reference
    ExeSha256=$ExpectedExeSha256
    SourceSha256=$driver
    Runs=$runs.ToArray()
    ReportSha256=$reportDigests.ToArray()
    LogSha256=$logDigest
    Graphs=@($graphs)
    Diff=$diff
}
if ($FullDiff){
    $sample['FullDiff']=& "$PSScriptRoot\verify-full.ps1" -Reports $Reports -Sample $sample
}
$sample
