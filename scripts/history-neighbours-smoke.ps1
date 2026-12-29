#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=50
)

# All clicks and text go to the private, read-only window. Do not synthesize
# modifier keys or change the user's keyboard, pointer, focus or clipboard.
. "$PSScriptRoot\checkout-probe.ps1" -Suite history-neighbours -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
. "$PSScriptRoot\history-probe.ps1"
$history=Join-Path $run 'history.jsonl'
$trace=Join-Path $run 'git.jsonl'
$report.Suite='HistoryNeighbours'
$report.States=[Collections.Generic.List[object]]::new()
$report.Forced=$false
$needle='listed-marker'

function New-NeighbourFixture {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Graph Fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','graph@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    foreach ($name in 'base','left','right') {
        if ($name -eq 'right') {
            $null=Invoke-CheckoutGit @('switch','-q','-c','side',$ids.base)
        }
        [IO.File]::WriteAllText((Join-Path $repo "$name.txt"),"$name sample")
        $null=Invoke-CheckoutGit @('add','--',"$name.txt")
        $message=if ($name -eq 'left') {'hidden first parent'} else {"$needle $name"}
        $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m',$message)
        $ids[$name]=Invoke-CheckoutGit @('rev-parse','HEAD')
    }
    $null=Invoke-CheckoutGit @('switch','-q','main')
    $null=Invoke-CheckoutGit @('merge','-q','--no-ff','--no-gpg-sign','-m',"$needle merge",'side')
    $ids.merge=Invoke-CheckoutGit @('rev-parse','HEAD')
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-list','--parents','-1','HEAD')) "$($ids.merge) $($ids.left) $($ids.right)" 'ordered merge parents'
    # Keep side as a named tip. First-parent traversal must still display
    # the right-hand commit, but cannot use it in place of the hidden left.
    foreach ($order in '--date-order','--topo-order') {
        $walk=(Invoke-CheckoutGit @('log',$order,'--first-parent','--branches','--format=%H',"--grep=$needle",'--')) -split '\r?\n'
        Test-CheckoutValue (($walk | Sort-Object) -join ',') (($ids.merge,$ids.right,$ids.base | Sort-Object) -join ',') "$order retains the second parent in filtered rows"
    }
}

function Get-NeighbourSnapshot {
    $proof=[ordered]@{
        Head=Invoke-CheckoutGit @('rev-parse','HEAD')
        Branch=Invoke-CheckoutGit @('symbolic-ref','HEAD')
        Refs=Invoke-CheckoutGit @('show-ref')
        Log=Invoke-CheckoutGit @('reflog','show','--all','--format=%H %gs')
        Status=Invoke-CheckoutGit @('status','--porcelain','--untracked-files=all')
    }
    foreach ($path in '.git\index','.git\config','base.txt','left.txt','right.txt') {
        $proof[$path]=(Get-FileHash -LiteralPath (Join-Path $repo $path)).Hash
    }
    $proof | ConvertTo-Json -Compress
}

function Wait-NeighbourRows([switch]$Filtered) {
    $present=@('history-select','graph-relations','history-back','history-search')
    $absent=@('history-options-close','history-listed-parent','graph-close','neighbour-close','problem')
    if ($Filtered) {
        $present+='history-clear','history-locate'
        $absent+='graph-row-0'
    } else {
        $absent+='history-clear','history-locate'
        $present+='graph-row-0'
    }
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $present -Absent $absent
}

function Wait-NeighbourEvent([int]$Start,[string]$Event,[string]$Expected,[int]$Rows,[int]$Visible,[int]$Graph,[bool]$First=$false) {
    $answer=@{}
    Wait-CheckoutCondition "$Event selects $Expected in $Visible of $Rows rows" {
        $records=[RevGroveProbe]::ReadRecords($history)
        for ($i=$Start; $i -lt $records.Count; $i++) {
            $state=$records[$i] | ConvertFrom-Json -AsHashtable
            if ($state.event -cne $Event) {continue}
            if ($state.selected -cne $Expected -or $state.rows -ne $Rows -or $state.visible -ne $Visible -or
                $state.graph -ne $Graph -or $state.first_parent -ne $First -or $state.tip -or $state.compared) {
                throw "Unexpected $Event result at record $i in $history"
            }
            $answer.State=$state
            return $true
        }
        return $false
    }
    $report.States.Add($answer.State)
}

function Open-NeighbourOptions([string]$Control) {
    Invoke-CheckoutClick $Control -Secondary
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-listed-child','history-listed-parent','history-options-close' -Absent 'graph-relations','graph-close','neighbour-close'
}

function Invoke-ListedStep(
    [ValidateSet('parent','child')][string]$Direction,[string]$Expected,
    [ValidateSet('all','quick','message')][string]$Mode='all',
    [switch]$PickSecond,[switch]$EmptyFirst,[switch]$Narrow
) {
    $filtered=$Mode -ne 'all'
    Wait-NeighbourRows -Filtered:$filtered
    $start=[RevGroveProbe]::ReadRecords($history).Count
    $origin=if ($Narrow) {'graph-relations'} else {"history-$Direction"}
    Open-NeighbourOptions $origin
    Invoke-CheckoutClick "history-listed-$Direction"
    if ($PickSecond) {
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'neighbour-close','neighbour-item-0','neighbour-item-1' -Absent 'neighbour-item-2','history-options-close'
        Invoke-CheckoutClick 'neighbour-item-1'
    }
    $event=if ($EmptyFirst) {'graph-list-empty'} else {'graph-list-jump'}
    $count=if ($filtered) {3} else {4}
    $rows=if ($Mode -eq 'message') {3} else {4}
    $graph=if ($Mode -eq 'message') {0} else {4}
    Wait-NeighbourEvent $start $event $Expected $rows $count $graph $EmptyFirst.IsPresent
    if ($EmptyFirst) {
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'neighbour-close' -Absent 'neighbour-item-0'
        Invoke-CheckoutClick 'neighbour-close'
    }
    Wait-NeighbourRows -Filtered:$filtered
    $changes=@([RevGroveProbe]::ReadRecords($history) | Select-Object -Skip $start | ConvertFrom-Json |
        Where-Object {$_.event -in 'graph-list-empty','graph-list-jump','graph-jump','jump','complete','recalled','filtered'})
    Test-CheckoutValue ($changes.event -join ',') $event "one $Mode $Direction action, no new history query"
}

function Get-NeighbourReads {
    foreach ($line in [RevGroveProbe]::ReadRecords($trace)) {
        if (!$line.Contains('"event":"start"')) {continue}
        $request=$line | ConvertFrom-Json -AsHashtable
        if ($request.argv -ccontains 'log' -and
            ($request.argv -ccontains '--no-walk=unsorted' -or $request.argv -ccontains '--ancestry-path')) {
            $request
        }
    }
}

function Test-NeighbourNavigation {
    $probe.Resize([int](1440*$probe.PixelScale()),[int](880*$probe.PixelScale()))
    Wait-NeighbourEvent 0 'complete' $ids.merge 4 4 4
    Wait-NeighbourRows
    # Closing either surface is a no-op. The direct relation viewer and
    # the multiple-parent picker must never be opened by the same gesture.
    $start=[RevGroveProbe]::ReadRecords($history).Count
    Open-NeighbourOptions 'history-parent'
    Invoke-CheckoutClick 'history-options-close'
    Wait-NeighbourRows
    Open-NeighbourOptions 'history-parent'
    Invoke-CheckoutClick 'history-listed-parent'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'neighbour-item-0','neighbour-item-1','neighbour-close' -Absent 'neighbour-item-2'
    Invoke-CheckoutClick 'neighbour-close'
    Wait-NeighbourRows
    Test-CheckoutValue ([RevGroveProbe]::ReadRecords($history).Count) $start 'menu and candidate dismissal preserve the selection and trail'
    Invoke-ListedStep parent $ids.right -PickSecond
    Invoke-ListedStep child $ids.merge

    Invoke-CheckoutClick 'history-search-mode'
    Invoke-CheckoutClick '已加载'
    $start=[RevGroveProbe]::ReadRecords($history).Count
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds $needle
    Wait-NeighbourEvent $start 'filtered' $ids.merge 4 3 4
    Invoke-ListedStep parent $ids.right quick
    foreach ($button in 'history-back','history-forward') {
        $start=[RevGroveProbe]::ReadRecords($history).Count
        Invoke-CheckoutClick $button
        $target=if ($button -eq 'history-back') {$ids.merge} else {$ids.right}
        Wait-NeighbourEvent $start 'recalled' $target 4 3 4
        Wait-NeighbourRows -Filtered
    }
    Invoke-ListedStep child $ids.merge quick
    foreach ($first in $true,$false) {
        $start=[RevGroveProbe]::ReadRecords($history).Count
        Invoke-CheckoutClick 'first-parent'
        Wait-NeighbourEvent $start 'filtered' $ids.merge 4 3 4 $first
        Wait-NeighbourRows -Filtered
        if ($first) {Invoke-ListedStep parent $ids.merge quick -EmptyFirst}
    }
    Invoke-CheckoutClick 'history-clear'
    Wait-NeighbourRows
    $probe.Resize([int](955*$probe.PixelScale()),[int](760*$probe.PixelScale()))
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'graph-relations','history-search-mode' -Absent 'history-child','history-parent'
    Invoke-CheckoutClick 'history-search-mode'
    Invoke-CheckoutClick '提交消息'
    $start=[RevGroveProbe]::ReadRecords($history).Count
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds $needle
    Wait-NeighbourEvent $start 'complete' $ids.merge 3 3 0
    Invoke-ListedStep parent $ids.right message -Narrow
    Invoke-ListedStep parent $ids.base message -Narrow
    Invoke-ListedStep child $ids.right message -Narrow
    Test-CheckoutValue (@(Get-NeighbourReads).Count) 0 'no global relation walk for list navigation'

    # Left click must still leave the sparse query and follow the real child.
    $probe.Resize([int](1440*$probe.PixelScale()),[int](880*$probe.PixelScale()))
    $start=[RevGroveProbe]::ReadRecords($history).Count
    Invoke-CheckoutClick 'history-child'
    Wait-NeighbourEvent $start 'complete' $ids.merge 4 4 4
    Wait-NeighbourRows
    $calls=@(Get-NeighbourReads)
    if ($calls.Count -ne 3 -or $calls[0].argv[-2] -cne $ids.right -or
        $calls[1].argv -cnotcontains "^$($ids.right)" -or $calls[2].argv[-2] -cne $ids.merge) {
        throw "Expected exactly one global child lookup from side to main. Inspect $trace"
    }
    $report.Checks.Add('ordinary left click still uses the global child lookup')
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no write operation in navigation'
}

$ids=[ordered]@{}
try {
    New-NeighbourFixture
    $report.Commits=$ids
    $before=Get-NeighbourSnapshot
    $app=New-CheckoutProcess $exe
    $app.Environment['REVGROVE_DATA_DIR']=Join-Path $run 'data'
    $app.Environment['REVGROVE_UI_LAYOUT']=$layout
    $app.Environment['REVGROVE_TIMINGS']=$events
    $app.Environment['REVGROVE_HISTORY_TRACE']=$history
    $app.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
    $probe.Start($app,$repo,$true)
    Wait-CheckoutCondition 'initial private window' { $null -ne $probe.WindowMs -and (Get-CheckoutCount 'history-complete') -ge 1 }
    Test-NeighbourNavigation
    $report.ExitCode=Close-CheckoutPhase 'navigation'
    Test-CheckoutValue ((Get-NeighbourSnapshot) -ceq $before) $true 'unchanged HEAD, refs, reflogs, index, configuration and files after exit'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {
        if ($null -ne $probe.Child -and !$report.Contains('Closures')) {
            $report.ExitCode=Close-CheckoutPhase 'navigation'
        }
    } finally {
        $probe.Dispose()
        $report.Forced=$probe.Forced
        if ($report.Forced -or $report.ExitCode -ne 0) {$report.Passed=$false}
        $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8NoBOM
    }
}
if (!$report.Passed) {throw "Neighbour navigation did not exit normally. Inspect $run"}
Write-Host "PASS HistoryNeighbours $($report.Checks.Count) checks. See $run."
