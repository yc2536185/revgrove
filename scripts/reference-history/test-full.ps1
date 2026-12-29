#Requires -Version 7.2
# Exercise the full-Diff reconciler with altered copies, including changes
# for which both copies carry a freshly recomputed digest.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string[]] $Reports,
    [Parameter(Mandatory)][string] $ExpectedExeSha256,
    [string] $ScratchRoot=(Join-Path $PSScriptRoot '..\..\.local\reference-controls')
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$verify=Join-Path $PSScriptRoot 'verify.ps1'
$options=@{
    ExpectedExeSha256=$ExpectedExeSha256
    LockSha256=(Get-FileHash -LiteralPath "$PSScriptRoot\..\..\Cargo.lock").Hash
}
$original=& $verify @options -Reports $Reports -FullDiff
$folder=Join-Path $ScratchRoot ([guid]::NewGuid().ToString('N'))
$copies=foreach ($path in $Reports){
    $src=Split-Path -Parent (Resolve-Path -LiteralPath $path).ProviderPath
    $dest=Join-Path $folder (Split-Path -Leaf $src)
    $null=New-Item -ItemType Directory -Path $dest
    foreach ($name in 'results.json','replay.log','full-diff.json','full-diff-parents.txt','full-diff.log'){
        Copy-Item -LiteralPath (Join-Path $src $name) -Destination $dest
    }
    Join-Path $dest 'results.json'
}
$sample=& $verify @options -Reports $copies
if ($sample.Contains('FullDiff')){throw 'A sampled run was incorrectly presented as full history.'}
$checks=[Collections.Generic.List[string]]::new()
function Assert-Invalid([string]$Label,[string]$Pattern,[scriptblock]$Alter) {
    for($i=0;$i -lt $copies.Count;$i++){
        $src=Split-Path -Parent (Resolve-Path -LiteralPath $Reports[$i]).ProviderPath
        $dest=Split-Path -Parent $copies[$i]
        $record=Get-Content -Raw -LiteralPath "$src\full-diff.json" -Encoding utf8|ConvertFrom-Json -AsHashtable
        $log=Join-Path $dest 'full-diff.log'
        $parents=Join-Path $dest 'full-diff-parents.txt'
        Copy-Item -LiteralPath "$src\full-diff.log" -Destination $log
        Copy-Item -LiteralPath "$src\full-diff-parents.txt" -Destination $parents
        & $Alter
        $record|ConvertTo-Json -Depth 8|Set-Content -LiteralPath "$dest\full-diff.json" -Encoding utf8NoBOM
    }
    $reason=''
    try{$null=& $verify @options -Reports $copies -FullDiff}catch{$reason=$_.Exception.Message}
    if (!$reason -or $reason -notmatch $Pattern){throw "Unexpected outcome for $Label ($reason)"}
    $checks.Add($Label)
    Write-Host "Rejected $Label ($reason)"
}
function Edit-Records([scriptblock]$Change) {
    $rows=[IO.File]::ReadAllLines($log)
    & $Change
    [IO.File]::WriteAllLines($log,$rows,[Text.UTF8Encoding]::new($false))
    $record.LogSha256=(Get-FileHash -LiteralPath $log).Hash
}
Assert-Invalid 'wrong library' 'Wrong full Diff source' {$record.DiffLibrarySha256='0'*64}
Assert-Invalid 'changed checkout' 'Unverified full Diff state' {$record.WorktreeClean=$false}
Assert-Invalid 'string instead of boolean' 'Unverified full Diff state' {$record.Passed='false'}
Assert-Invalid 'damaged log' 'Full Diff logs differ' {[IO.File]::AppendAllText($log,'!')}
Assert-Invalid 'different runs' 'Full Diff logs differ' {
    if ($i -eq 1){Edit-Records {$rows[0]=$rows[1]}}
}
Assert-Invalid 'different parent' 'Unexpected first parents' {
    $pairs=[IO.File]::ReadAllText($parents)
    [IO.File]::WriteAllText($parents,$pairs.Substring(0,41)+('0'*40)+$pairs.Substring(81))
    $record.ParentListSha256=(Get-FileHash -LiteralPath $parents).Hash
}
Assert-Invalid 'truncated log' 'Incomplete full Diff records' {
    [IO.File]::WriteAllLines($log,([IO.File]::ReadAllLines($log)[0..100]))
    $record.LogSha256=(Get-FileHash -LiteralPath $log).Hash
}
Assert-Invalid 'duplicate entry' 'Unexpected full Diff record' {Edit-Records {$rows[1]=$rows[0]}}
Assert-Invalid 'out of order' 'Unexpected full Diff record' {Edit-Records {$rows[0],$rows[1]=$rows[1],$rows[0]}}
Assert-Invalid 'unbalanced binary' 'Inconsistent full Diff record' {
    Edit-Records {
        $parts=$rows[0].Split(' ')
        $parts[9]=[string](1+[int]$parts[9])
        $rows[0]=$parts -join ' '
    }
}
Assert-Invalid 'altered counts' 'Full Diff totals disagree' {
    Edit-Records {
        $parts=$rows[0].Split(' ')
        $parts[4]=[string](1+[int]$parts[4])
        $rows[0]=$parts -join ' '
    }
}
Assert-Invalid 'altered profile summary' 'Full Diff totals disagree' {
    $record.Summary[0]=$record.Summary[0].Replace('merges=356','merges=355')
}
$final=& $verify @options -Reports $Reports -FullDiff
if (($original|ConvertTo-Json -Depth 12) -cne ($final|ConvertTo-Json -Depth 12)){
    throw 'Input reports changed during negative controls.'
}
[pscustomobject]@{Passed=$true;Rejected=$checks.Count;OriginalRecords=$final.FullDiff.Records;Folder=$folder}
