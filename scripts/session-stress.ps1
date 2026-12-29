#Requires -Version 7.2
# Exercise eviction, status invalidation and repeated navigation on real
# linked checkouts without opening any existing user repository.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RustExe,
    [ValidateRange(1,80)][int]$Rounds=12,
    [ValidateRange(10,120)][int]$TimeoutSeconds=45
)
. "$PSScriptRoot\acceptance-proof.ps1"
$lane=Enter-RgDesktopLane
try {
. "$PSScriptRoot\checkout-probe.ps1" -Suite checkout -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

function Read-StressProcess([int]$Round) {
    $probe.Observe()
    $child=$probe.Child
    $child.Refresh()
    [ordered]@{
        Round=$Round
        ElapsedSeconds=[math]::Round($probe.Clock.Elapsed.TotalSeconds,2)
        WorkingSetMiB=[math]::Round($child.WorkingSet64/1MB,2)
        PrivateMiB=[math]::Round($child.PrivateMemorySize64/1MB,2)
        Handles=$child.HandleCount
        Threads=$child.Threads.Count
        CpuSeconds=[math]::Round($child.TotalProcessorTime.TotalSeconds,2)
    }
}
function Get-StressPath([int]$Round,[int]$Slot) { '独有-{0:D3}-{1:D2}.txt' -f $Round,$Slot }
function Test-StressTab([int]$Slot){
    $name=Split-Path -Leaf $paths[$Slot]
    Wait-CheckoutCondition "active $name" {
        $probe.Title.Contains($name) -and (Get-CheckoutRegion "tab-$Slot") -and (Get-CheckoutRegion 'tab-next')
    }
}
function Write-StressSwitch($Record) {
    # Observe() already ran in the wait loop. Keep its last title even when
    # activation timed out; never send another input to recover a failed step.
    $Record.LastTitle=$probe.Title
    $title=if ($Record.Contains('ActiveTitle')) { $Record.ActiveTitle } else { $Record.LastTitle }
    $Record.ActualSlot=if ($title -match '工作树-(\d{2})(?!\d)') { [int]$Matches[1] } else { $null }
    $Record.EndMs=[math]::Round($probe.Clock.Elapsed.TotalMilliseconds,2)
    $line=ConvertTo-Json -InputObject $Record -Depth 4 -Compress
    [IO.File]::AppendAllText("$run\switches.ndjson",$line+[Environment]::NewLine)
}
$paths=[Collections.Generic.List[string]]::new()
$initial=[Collections.Generic.List[object]]::new()
$observations=[Collections.Generic.List[object]]::new()
$report.Scenario='linked-worktree-rotation'
$report.Rounds=$Rounds
$report.Measurements=$observations
$report.Transitions=0
$currentSwitch=$null
try {
    for($family=0; $family -lt 3; $family++){
        $primary=Join-Path $sample ('工作树-{0:D2}' -f (4*$family))
        $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main',$primary)
        [IO.File]::WriteAllText("$primary\main.txt","common content $family")
        $null=Invoke-CheckoutGit @('-C',$primary,'add','--','main.txt')
        $null=Invoke-CheckoutGit @('-C',$primary,'-c','user.name=Local','-c','user.email=fixture@example.invalid','commit','--no-gpg-sign','--quiet','-m',"family $family")
        $paths.Add($primary)
        foreach ($branch in 1..3){
            $path=Join-Path $sample ('工作树-{0:D2}' -f $paths.Count)
            $null=Invoke-CheckoutGit @('-C',$primary,'worktree','add','--quiet','-b',"topic/$branch",'--',$path,'HEAD')
            $paths.Add($path)
        }
    }
    foreach($path in $paths) {
        $indexPath=Invoke-CheckoutGit @('-C',$path,'rev-parse','--path-format=absolute','--git-path','index')
        $initial.Add(@{
            Branch=(Invoke-CheckoutGit @('-C',$path,'symbolic-ref','HEAD'))
            Commit=(Invoke-CheckoutGit @('-C',$path,'rev-parse','HEAD'))
            Index=$indexPath
            SHA=(Get-FileHash -LiteralPath $indexPath).Hash
        })
    }
    $catalog=@(foreach ($path in $paths){@{path=$path;verified_root=$true}})
    $space=@{name='本地压力样本';tabs=$paths.ToArray();repos=$catalog;selected=11}
    $session="$run\data\session.json"
    @{schema=2;warm_tabs=3;library=@{current=0;spaces=@($space)}}|ConvertTo-Json -Depth 9|Set-Content -LiteralPath $session -Encoding utf8NoBOM
    Start-CheckoutWindow ''
    $report.ProbeStartUtc=$probe.UtcStart.ToString('O')
    $probe.Resize(1130,750)
    Test-StressTab 11
    $observations.Add((Read-StressProcess 0))
    foreach($round in 1..$Rounds) {
        foreach($slot in 0..11) {
            $currentSwitch=[ordered]@{
                Sequence=$report.Transitions+1
                Round=$round
                ExpectedSlot=$slot
                Step='create-entry'
                StartMs=[math]::Round($probe.Clock.Elapsed.TotalMilliseconds,2)
            }
            # This file exists only in the next checkout. A hit on a
            # retained list from another tab or an earlier round cannot pass.
            $name=Get-StressPath $round $slot
            $target=Join-Path $paths[$slot] $name
            [IO.File]::WriteAllText($target,"working entry $round $slot")
            $currentSwitch.Step='locate-tab-next'
            Invoke-CheckoutClick 'tab-next' -Timing $currentSwitch
            $currentSwitch.Step='await-active-tab'
            Test-StressTab $slot
            $currentSwitch.ActiveObservedMs=[math]::Round($probe.Clock.Elapsed.TotalMilliseconds,2)
            $currentSwitch.ActiveTitle=$probe.Title
            $currentSwitch.Step='open-palette'
            Invoke-CheckoutClick 'palette'
            Wait-CheckoutCondition 'file search open' { Get-CheckoutRegion 'dismiss-palette' }
            $currentSwitch.Step='find-unique-file'
            $probe.Text("//$name")
            Wait-CheckoutCondition "unique status entry $round/$slot" {
                (Get-CheckoutRegion 'palette-file-scope') -and (Get-CheckoutRegion 'palette-row-0') -and
                !(Get-CheckoutRegion 'palette-row-1') -and !(Get-CheckoutRegion 'palette-editor')
            }
            $before=Get-CheckoutCount 'diff-ready'
            $currentSwitch.Step='open-file'
            Invoke-CheckoutStep 'palette-row-0' 'palette-open-worktree'
            $currentSwitch.Step='await-worktree-diff'
            Wait-CheckoutCondition "worktree Diff $round/$slot" {
                (Get-CheckoutRegion 'pane-worktree') -and (Get-CheckoutCount 'diff-ready') -gt $before
            }
            $currentSwitch.Step='verify-active-tab'
            Test-StressTab $slot
            $currentSwitch.Step='restore-history'
            Invoke-CheckoutClick 'history'
            Wait-CheckoutCondition 'history navigation restored' {
                (Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'pane-worktree')
            }
            $report.Transitions++
            $currentSwitch.Step='complete'
            Write-StressSwitch $currentSwitch
            $currentSwitch=$null
        }
        [Threading.Thread]::Sleep(650)
        $row=Read-StressProcess $round
        $observations.Add($row)
        $row|ConvertTo-Json -Compress|Add-Content -LiteralPath "$run\process.ndjson" -Encoding utf8NoBOM
        Write-Host "Round $round / $Rounds. Switches $($report.Transitions). Private MiB $($row.PrivateMiB). Handles $($row.Handles)."
    }
    Test-CheckoutValue (Get-CheckoutCount 'palette-open-worktree') (12*$Rounds) 'one correct worktree view per switch'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no successful write command'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') 0 'no failed write command'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    if ($null -ne $currentSwitch) {
        $currentSwitch.Failure=$report.Failure
        $report.FailedSwitch=$currentSwitch
        try { Write-StressSwitch $currentSwitch }
        catch { $report.SwitchLogError=$_.Exception.Message }
    }
    throw
} finally {
    Stop-CheckoutWindow
}
if(!$report.Passed) {throw "Window did not close cleanly in $run"}
$report.Passed=$false
try {
    $saved=Get-Content -Raw -LiteralPath $session |ConvertFrom-Json -AsHashtable
    Test-CheckoutValue $saved.library.spaces[0].selected 11 'last active checkout persisted'
    Test-CheckoutValue ($saved.library.spaces[0].tabs -join '|').Replace('\','/') ($paths -join '|').Replace('\','/') 'tab order and roots preserved'
    . "$PSScriptRoot\session-events.ps1"
    $report.Trace=Assert-RgStressEvents $events $report.Transitions
    foreach ($slot in 0..11){
        $path=$paths[$slot]
        $old=$initial[$slot]
        Test-CheckoutValue (Get-FileHash -LiteralPath $old.Index).Hash $old.SHA "index unchanged $slot"
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$path,'rev-parse','HEAD')) $old.Commit "commit unchanged $slot"
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$path,'symbolic-ref','HEAD')) $old.Branch "branch unchanged $slot"
        $status=Invoke-CheckoutGit @('-C',$path,'status','--porcelain=v1','--untracked-files=all','-z')
        $changed=$status.Split([char]0,[StringSplitOptions]::RemoveEmptyEntries)
        Test-CheckoutValue $changed.Count $Rounds "exact change count $slot"
        foreach ($round in 1..$Rounds) {
            $leaf=Get-StressPath $round $slot
            if (("?? "+$leaf) -cnotin $changed -or [IO.File]::ReadAllText((Join-Path $path $leaf)) -cne "working entry $round $slot"){
                throw "Unexpected file content or state after $round/$slot"
            }
        }
    }
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    $report|ConvertTo-Json -Depth 8|Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
Write-Host "PASS $($report.Transitions) active tabs, exact per-visit change queries, index and branch preservation"
} finally {Exit-RgDesktopLane $lane}
