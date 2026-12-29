#Requires -Version 7.2
# Verify an existing run without starting any application. The return value
# deliberately omits local paths and the user's original tabs and selections.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Report,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string] $ExpectedExeSha256
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$stage='report'
try {
    $file=(Resolve-Path -LiteralPath $Report).Path
    $dir=Split-Path -LiteralPath $file
    $digest=(Get-FileHash -LiteralPath $file).Hash
    $r=Get-Content -LiteralPath $file -Raw -Encoding UTF8 | ConvertFrom-Json -AsHashtable -Depth 24
    if (![object]::Equals($r.Passed,$true) -or $r.Stage -cne 'complete' -or
        ![object]::Equals($r.Forced,$false) -or $r.ExitCode -ne 0 -or $r.MainExitCode -ne 0 -or
        $r.OriginalTabs -lt 1 -or $r.ArkeChecks.Count -ne 4) {throw 'incomplete'}
    $stage='program'
    if ($r.SHA256 -ine $ExpectedExeSha256 -or $r.ArkeSHA256 -cnotmatch '^[0-9A-F]{64}$' -or
        $r.ArkeVersion -cne '0.15.2' -or
        (Get-FileHash -LiteralPath (Join-Path $dir 'revgrove.exe')).Hash -cne $r.SHA256) {throw 'image'}
    $stage='inputs'
    $expected=& "$PSScriptRoot\window-inputs.ps1"
    if ($r.Inputs.Count -ne $expected.Count) {throw 'input count'}
    foreach ($key in $expected.Keys) {
        if ($r.Inputs[$key] -cne $expected[$key]) {throw 'input changed'}
    }
    $stage='sample'
    if (![IO.Path]::IsPathFullyQualified($r.Fixture) -or
        [IO.Path]::GetFileName($r.Fixture) -cnotmatch '^sg-explorer-window-[a-f0-9]{32}$') {throw 'root'}
    $main=[IO.Path]::Combine($r.Fixture,'中文 仓库')
    $linked=[IO.Path]::Combine($r.Fixture,'关联 工作树 02')
    $leaf=[IO.Path]::Combine($main,'变更 100% & (1), 中文.cmd')
    if ($r.GitRoot -cne $main.Replace('\','/') -or
        'fixture worktrees and command file preserved' -cnotin $r.Checks) {throw 'checkout'}
    $names='toolbar','background-worktree','file-reveal','read-only-file'
    for($i=0;$i -lt $names.Count;$i++){
        $stage=$names[$i]
        $row=$r.ArkeChecks[$i]
        $item=$row.Evidence
        $folder=if($i -eq 1){$linked}else{$main}
        $signal=if($i -lt 2){'explorer-folder-accepted'}else{'explorer-file-accepted'}
        if ($row.Name -cne $stage -or $row.Signal -cne $signal -or
            $row.Channel -cne 'manager-arke-confirmed' -or $item.Method -cne 'Arke API v1 state' -or
            $row.Expected -cne $folder -or $item.Directory -ine $folder -or
            "$stage used the registered Arke integration" -cnotin $r.Checks) {throw 'target'}
        foreach($value in $row.Accepted,$row.CloseAccepted,$row.Restored,$item.Foreground,$item.ActiveNewTab) {
            if(![object]::Equals($value,$true)){throw 'visibility or restoration'}
        }
        if ($i -lt 2) {
            if ($item.SelectedCount -ne 0 -or $item.SelectedPath -or $row.ExpectedSelection) {throw 'folder selection'}
        } elseif ($item.SelectedCount -ne 1 -or $item.SelectedPath -ine $leaf -or $row.ExpectedSelection -cne $leaf) {
            throw 'file selection'
        }
    }
    $stage='trace'
    foreach($phase in 'events.tsv','readonly-events.tsv') {
        $trace=Get-Content -LiteralPath (Join-Path $dir $phase) -Encoding utf8
        $actual=@($trace | Where-Object {$_ -cmatch '\t(manager-|explorer-(folder-accepted|file-accepted|failed|callback-stale))'} |
            ForEach-Object {($_ -split '\t',2)[1]})
        $one='manager-arke-confirmed','explorer-file-accepted'
        $folder='manager-arke-confirmed','explorer-folder-accepted'
        $want=if($phase -eq 'events.tsv'){ $folder+$folder+$one }else{ $one }
        if (($actual -join '/') -cne ($want -join '/')) {throw 'missing or repeated dispatch'}
    }
    if((Get-FileHash -LiteralPath $file).Hash -cne $digest){throw 'changed report'}
    [pscustomobject][ordered]@{SHA256=$r.SHA256;ArkeVersion=$r.ArkeVersion;ArkeSHA256=$r.ArkeSHA256
        ReportSha256=$digest;Targets=4;Folders=2;Files=2;Restored=4;Inputs=$expected.Count}
} catch {
    throw "Arke verification failed ($stage)."
}
