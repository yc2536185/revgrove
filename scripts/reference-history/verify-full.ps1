#Requires -Version 7.2
# Called by verify.ps1 -FullDiff after reconciling the two sampled replays.
# Recompute totals from each commit, keeping each run tied to its own rlib.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string[]] $Reports,
    [Parameter(Mandatory)][System.Collections.IDictionary] $Sample
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$source=(Get-FileHash -LiteralPath "$PSScriptRoot\full_diff.rs").Hash
$commits=6166
$profiles='u3','u0','u5-cr'
$fields='nonempty bytes files renames added removed binary unchanged_binary binary_markers hunks unified split paired eof_notes'.Split(' ')
$digests=[Collections.Generic.List[string]]::new()
$parentHash=$null
$logHash=$null
$summary=$null

function Read-DiffEvidence([string]$Name,[long]$Limit) {
    $path=Join-Path $dir $Name
    if ((Get-Item -LiteralPath $path).Length -gt $Limit) {throw "Oversized history evidence $Name"}
    $bytes=[IO.File]::ReadAllBytes($path)
    if ($bytes.Length -gt $Limit) {throw "Oversized history evidence $Name"}
    @{
        Hash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
        Text=[Text.UTF8Encoding]::new($false,$true).GetString($bytes).TrimStart([char]0xfeff)
    }
}

if ($Reports.Count -ne 2 -or $Sample.Runs.Count -ne 2){throw 'Expected two full history runs.'}
for ($run=0;$run -lt 2;$run++){
    $file=(Resolve-Path -LiteralPath $Reports[$run]).ProviderPath
    $dir=Split-Path -Parent $file
    $original=Read-DiffEvidence 'results.json' 128KB
    if ((Split-Path $dir -Leaf) -cne $Sample.Runs[$run] -or $original.Hash -cne $Sample.ReportSha256[$run]) {
        throw 'Full Diff does not belong to the sampled run.'
    }
    $sampled=$original.Text|ConvertFrom-Json -AsHashtable
    $report=Read-DiffEvidence 'full-diff.json' 64KB
    $r=$report.Text|ConvertFrom-Json -AsHashtable
    foreach($key in 'Passed','IndexUnchanged','RefsUnchanged','WorktreeClean'){
        if ($r[$key] -isnot [bool] -or !$r[$key]){throw "Unverified full Diff state $key"}
    }
    if ($r.Head -cne $Sample.Commit -or $r.ExecutableSha256 -cne $Sample.ExeSha256 -or
        $r.CargoLockSha256 -cne $sampled.CargoLockSha256 -or $r.DriverSourceSha256 -cne $source -or
        $r.DiffLibrarySha256 -cne $sampled.Libraries.revgrove_diff -or $r.Summary.Count -ne $profiles.Count){
        throw 'Wrong full Diff source, library, lockfile, program or profiles.'
    }
    $parents=Read-DiffEvidence 'full-diff-parents.txt' 1MB
    $log=Read-DiffEvidence 'full-diff.log' 8MB
    if ($parents.Hash -cne $r.ParentListSha256 -or ($run -and $parentHash -cne $parents.Hash)){
        throw 'Full Diff parent tables differ.'
    }
    if ($log.Hash -cne $r.LogSha256 -or ($run -and $logHash -cne $log.Hash)){
        throw 'Full Diff logs differ.'
    }
    if ($run -and ($summary -join '|') -cne ($r.Summary -join '|')){throw 'Full Diff summaries differ.'}
    $parentHash=$parents.Hash
    $logHash=$log.Hash
    $summary=$r.Summary
    $digests.Add($report.Hash)
}

# Allow different tie ordering between Git versions, but pin the actual
# v2026.26 ID/first-parent pairs, sorted ordinally with one LF per pair.
$pairs=$parents.Text.Split([char]10)
if ($pairs.Count -ne $commits+1 -or $pairs[-1] -cne '' -or !$pairs[0].StartsWith($Sample.Commit+' ',[StringComparison]::Ordinal)){
    throw 'Incomplete full Diff parents.'
}
$sorted=[string[]]$pairs[0..($commits-1)]
[Array]::Sort($sorted,[StringComparer]::Ordinal)
$canonical=[Text.Encoding]::ASCII.GetBytes(($sorted -join [char]10)+[char]10)
if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($canonical)) -cne
    '9EA101E50FD39E51382493E2A9D68218EC74FD2FD355C99EE76629A441ABFDD9'){
    throw 'Unexpected first parents for v2026.26.'
}
$rows=$log.Text -split '\r?\n'
if ($rows.Count -ne ($commits+1)*$profiles.Count+2 -or $rows[-1] -cne '' -or
    $rows[-2] -cne 'PASS v2026.26 all commits / first-parent patches / raw blobs / numstat / split rows'){
    throw 'Incomplete full Diff records.'
}
# Both inputs now have identical checked bytes. Validate the shared stream once.
$cursor=0
$totals=foreach ($profile in $profiles){
    $sum=[long[]]::new($fields.Count)
    for($j=0;$j -lt $commits;$j++){
        $line=$rows[$cursor++]
        $prefix="PATCH $profile "+$pairs[$j].Substring(0,40)+' '
        if (!$line.StartsWith($prefix,[StringComparison]::Ordinal) -or
            $line.Substring($prefix.Length) -cnotmatch '^[01](?: (?:0|[1-9][0-9]{0,8})){13}$'){
            throw "Unexpected full Diff record $profile at position $j"
        }
        $n=[long[]]$line.Substring($prefix.Length).Split(' ')
        $annotations=$n[10]-$n[11]-$n[12]
        if ($n[0] -ne [int]($n[1] -gt 0) -or $n[0] -ne [int]($n[2] -gt 0) -or
            $n[1] -gt 128MB -or $n[3] -gt $n[2] -or $n[6] -gt $n[2] -or $n[6] -ne $n[7]+$n[8] -or
            $n[10] -lt $n[4]+$n[5]+$n[9] -or $n[10] -gt $n[1] -or $n[11] -lt $n[12] -or
            $annotations -lt 0 -or $annotations -gt $n[13] -or $n[13] -gt $n[10]){
            throw "Inconsistent full Diff record $profile at position $j"
        }
        for($i=0;$i -lt $sum.Length;$i++){$sum[$i]+=$n[$i]}
    }
    $expected="FULL profile=$profile commits=$commits merges=356"
    $entry=[ordered]@{Profile=$profile;Commits=$commits;Merges=356}
    for($i=0;$i -lt $sum.Length;$i++){
        $expected+=" $($fields[$i])=$($sum[$i])"
        $entry[$fields[$i]]=$sum[$i]
    }
    if ($rows[$cursor++] -cne $expected -or $summary[[array]::IndexOf($profiles,$profile)] -cne $expected -or
        $entry.unchanged_binary -ne 130 -or !$entry.hunks -or !$entry.eof_notes -or !$entry.paired){
        throw "Full Diff totals disagree for $profile"
    }
    $entry
}
[ordered]@{
    SourceSha256=$source
    ParentListSha256=$parentHash
    ReportSha256=$digests.ToArray()
    LogSha256=$logHash
    Records=$commits*$profiles.Count
    Profiles=@($totals)
}
