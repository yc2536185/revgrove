#Requires -Version 7.2
# The repository and its remote-tracking names are local, disposable fixtures.
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=55,
    [switch]$ReadOnly
)
. "$PSScriptRoot\checkout-probe.ps1" -Suite branch-double -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='BranchDouble'
$report.ReadOnly=[bool]$ReadOnly
$code=Join-Path $repo '中文 文件.txt'
$clean='feature/温度'
$dirty='hotfix/review'
$interrupt='zz-cancel'
$report.CancelEvidence=[Collections.Generic.List[object]]::new()

function Get-DoubleBranchState {
    return (@(
        Invoke-CheckoutGit @('for-each-ref','--format=%(refname) %(objectname) %(upstream)')
        Invoke-CheckoutGit @('symbolic-ref','HEAD')
        Invoke-CheckoutGit @('status','--porcelain=v2','--branch')
        Invoke-CheckoutGit @('ls-files','--stage')
        (Get-FileHash -LiteralPath "$repo\.git\config").Hash
        (Get-FileHash -LiteralPath $code).Hash
    ) -join [char]10)
}

function Test-TrackingBranch([string]$Name,[string]$Expected) {
    $value=Invoke-CheckoutGit @('for-each-ref','--format=%(objectname) %(upstream)',"refs/heads/$Name")
    Test-CheckoutValue $value "$Expected refs/remotes/origin/$Name" "correct local tip and upstream for $Name"
    Test-CheckoutValue (Invoke-CheckoutGit @('config','--get',"branch.$Name.remote")) 'origin' "correct remote for $Name"
    Test-CheckoutValue (Invoke-CheckoutGit @('config','--get',"branch.$Name.merge")) "refs/heads/$Name" "correct remote source for $Name"
}

function Test-HubLocalSwitch([string]$Branch,[string]$Expected,[string]$Bytes) {
    $reference="refs/heads/$Branch"
    $refs=(Invoke-CheckoutGit @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/remotes')) -split '\r?\n'
    $i=[Array]::IndexOf($refs,$reference)
    if ($i -lt 0) {throw "Missing local branch $Branch"}
    $original=Get-DoubleBranchState
    $ready=Get-CheckoutCount 'checkout-ready'
    $triggers=Get-CheckoutCount 'checkout-trigger'
    $writes=Get-CheckoutCount 'write-ok'
    $history=Get-CheckoutCount 'history-complete'
    $previews=Get-CheckoutCount 'plan-ready'
    $confirmed=Get-CheckoutCount 'plan-confirmed'
    Open-CheckoutBranch $reference
    Wait-CheckoutCondition "selected local ref $reference" {
        (Get-CheckoutRegion "hub-selected-source-$i") -and
        [bool](Get-CheckoutRegion 'ref-switch') -ne [bool]$ReadOnly
    }
    Test-CheckoutValue (Get-DoubleBranchState) $original 'selecting a local row leaves the checkout alone'
    Test-CheckoutValue (Get-CheckoutCount 'checkout-trigger') $triggers 'one click did not start checkout'
    [Threading.Thread]::Sleep([int][SgBranchClock]::GetDoubleClickTime()+80)
    Invoke-CheckoutClick "hub-row-$i" -Double
    if ($ReadOnly) {
        $probe.Key(40)
        Wait-CheckoutCondition 'manager stays navigable after a read-only local double click' {
            (Get-CheckoutRegion "hub-selected-$($i+1)") -and !(Get-CheckoutRegion 'plan-confirm')
        }
        Test-CheckoutValue (Get-CheckoutCount 'checkout-trigger') $triggers 'read-only local double click cannot start a switch'
        Test-CheckoutValue (Get-DoubleBranchState) $original 'read-only local double click preserved all checkout data'
        return
    }
    Wait-CheckoutCondition "manager switched to $Branch and repainted history and sidebar" {
        (Get-CheckoutCount 'checkout-ready') -eq ($ready+1) -and
        (Get-CheckoutCount 'history-complete') -gt $history -and
        !(Get-CheckoutRegion 'close-hub') -and !(Get-CheckoutRegion 'plan-confirm')
    }
    Test-CheckoutValue (Get-CheckoutCount 'checkout-trigger') ($triggers+1) 'one local switch request'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') ($writes+1) 'one local switch completed'
    Test-CheckoutValue (Get-CheckoutCount 'plan-ready') $previews 'clean double click needed no confirmation'
    Test-CheckoutValue (Get-CheckoutCount 'plan-confirmed') $confirmed 'no simulated confirmation'
    Test-CheckoutValue (Invoke-CheckoutGit @('symbolic-ref','HEAD')) $reference 'manager switched to the exact branch'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $Expected 'manager switched to the exact tip'
    Test-CheckoutValue (Invoke-CheckoutGit @('cat-file','blob',':中文 文件.txt')) $Bytes 'index follows the local tip'
    Test-CheckoutValue ([IO.File]::ReadAllText($code)) $Bytes 'worktree follows the local tip'
}

function Test-OldSidebarPress([string]$Button) {
    $old=Get-CheckoutRegion $Button
    $reads=Get-CheckoutCount 'history-complete'
    $before=Get-DoubleBranchState
    $probe.Click($old[0],$old[1],$false)
    [Threading.Thread]::Sleep(50)
    $probe.Pointer(0x201,$old[0],$old[1],1)
    try {
        $probe.Key(116)
        Wait-CheckoutCondition 'F5 finished with the second local press held down' {
            (Get-CheckoutCount 'history-complete') -gt $reads -and
                ((Get-CheckoutRegion $Button) -join ',') -ceq ($old -join ',')
        }
    } finally {
        $probe.Pointer(0x202,$old[0],$old[1],0)
    }
    $report.Clicks.Add("$Button release over a refreshed row")
    Test-CheckoutValue (Get-DoubleBranchState) $before 'stale release kept the original checkout'
    Test-CheckoutValue (Get-CheckoutCount 'checkout-trigger') 0 'a held press across F5 cannot start a local switch'
}

function Test-LocalInterruption([string]$Button,[ValidateSet('Escape','Click','Approved')] [string]$Action) {
    $mode='direct'
    if ($Action -ceq 'Approved') {
        Open-CheckoutBranch "refs/heads/$interrupt"
        Invoke-CheckoutStep 'ref-switch' 'plan-ready'
        $Button='plan-confirm'
        $mode='execute'
    }
    $before=Get-DoubleBranchState
    $indexHash=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
    $count=Get-CheckoutCount 'checkout-cancelled'
    $dispatch=Get-CheckoutCount 'checkout-dispatch'
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    [Threading.Thread]::Sleep([int][SgBranchClock]::GetDoubleClickTime()+80)
    $point=Get-CheckoutRegion $Button
    if (!$point -or $point[2] -lt 8 -or $point[3] -lt 8) { throw "Lost $Button before $Action" }
    if ($Action -ceq 'Approved') { $probe.Click($point[0],$point[1],$false) }
    else { $probe.DoubleClick($point[0],$point[1]) }
    $report.Clicks.Add("$Button before $Action")
    # Require a dispatched job and actual controls painted in the same frame.
    # No fake timer, delayed Git shim, or repeat click if the deadline is missed.
    Wait-CheckoutCondition "live local checkout progress before $Action" {
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $frame.Contains('checkout-progress') -and $frame.Contains('checkout-cancel') -and
            (Get-CheckoutCount 'checkout-dispatch') -eq ($dispatch+1)
    }
    if ($Action -ceq 'Escape') { $probe.Key(27) }
    else {
        $stop=Get-CheckoutRegion 'checkout-cancel'
        if (!$stop) { throw "Lost live cancel for $Action" }
        $probe.Click($stop[0],$stop[1],$false)
    }
    $report.Clicks.Add("cancel by $Action")
    Wait-CheckoutCondition "worker and UI acknowledged $Action" {
        (Get-CheckoutCount 'checkout-cancelled') -eq ($count+1) -and
            !(Get-CheckoutRegion 'checkout-progress') -and !(Get-CheckoutRegion 'plan-confirm') -and
            @([RevGroveProbe]::ReadRecords($events) | Select-Object -Skip $offset |
                Where-Object { $_ -cmatch '\tcheckout-metrics=' }).Count -eq 1
    }
    $log=@([RevGroveProbe]::ReadRecords($events) | Select-Object -Skip $offset)
    $scheduled=($log -cmatch '\tcheckout-scheduled=') -creplace '^.*\tcheckout-scheduled=' | ConvertFrom-Json
    $metrics=($log -cmatch '\tcheckout-metrics=') -creplace '^.*\tcheckout-metrics=' | ConvertFrom-Json
    Test-CheckoutValue $scheduled.mode $mode 'requested the intended checkout lifecycle'
    Test-CheckoutValue $metrics.id $scheduled.id 'the same worker request finished'
    Test-CheckoutValue $metrics.outcome 'cancelled' 'checkout checks were actually interrupted'
    Test-CheckoutValue $metrics.stages_us.switching 0 'worker never entered Git switch'
    Test-CheckoutValue (Get-CheckoutCount 'checkout-switching') 0 'no late switch'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no write after cancel'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') 0 'no failed write after cancel'
    Test-CheckoutValue (Get-DoubleBranchState) $before 'late worker reply preserved refs, config, index and bytes'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$repo\.git\index").Hash $indexHash 'cancel preserved the exact index'
    Test-CheckoutValue (Test-Path -LiteralPath "$repo\取消验证") $false 'no file from the target branch appeared'
    $report.CancelEvidence.Add([ordered]@{Action=$Action;Scheduled=$scheduled;Completed=$metrics})
}

function Invoke-HubTracking([string]$Branch,[string]$Outcome) {
    $original=Get-DoubleBranchState
    $reference="refs/remotes/origin/$Branch"
    $refs=(Invoke-CheckoutGit @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/remotes')) -split '\r?\n'
    $i=[Array]::IndexOf($refs,$reference)
    if($i -lt 0){throw 'Fixture remote not listed'}
    $writes=Get-CheckoutCount 'auto-track-start'
    $reads=Get-CheckoutCount 'history-complete'
    $prior=Get-CheckoutCount $Outcome
    Open-CheckoutBranch $reference
    Wait-CheckoutCondition "selected $reference" {
        (Get-CheckoutRegion "hub-selected-source-$i") -and (Get-CheckoutRegion "hub-row-$i") -and
        !(Get-CheckoutRegion 'plan-confirm')
    }
    Test-CheckoutValue (Get-DoubleBranchState) $original 'single click only selected the reference'
    Test-CheckoutValue (Get-CheckoutCount 'auto-track-start') $writes 'no single-click write'
    # Start an independent pair outside the user's double-click interval.
    [Threading.Thread]::Sleep([int][SgBranchClock]::GetDoubleClickTime()+80)
    $position=Get-CheckoutRegion "hub-row-$i"
    if(!$position -or $position[2] -lt 40 -or $position[3] -lt 18){throw 'lost remote row'}
    $probe.DoubleClick($position[0],$position[1])
    $report.Clicks.Add("double hub-row-$i")
    if ($ReadOnly) {
        $probe.Key(38)
        Wait-CheckoutCondition 'read-only manager can still navigate' {
            (Get-CheckoutRegion "hub-selected-$($i-1)") -and !(Get-CheckoutRegion 'plan-confirm')
        }
        Test-CheckoutValue (Get-CheckoutCount 'auto-track-start') 0 'read-only double click cannot submit'
        Test-CheckoutValue (Get-DoubleBranchState) $original 'read-only ref, config, index and file unchanged'
        return
    }
    Wait-CheckoutCondition "one remote operation and refresh for $Branch" {
        (Get-CheckoutCount 'auto-track-start') -eq ($writes+1) -and
        (Get-CheckoutCount $Outcome) -eq ($prior+1) -and
        (Get-CheckoutCount 'history-complete') -gt $reads -and
        !(Get-CheckoutRegion 'close-hub') -and !(Get-CheckoutRegion 'plan-confirm')
    }
    if ($Outcome -ceq 'write-error') {
        Test-CheckoutValue (Get-DoubleBranchState) $original 'name conflict cannot move an existing branch'
    }
}

if(!('SgBranchClock' -as [type])) {
    Add-Type 'using System.Runtime.InteropServices;public static class SgBranchClock { [DllImport("user32.dll")]public static extern uint GetDoubleClickTime(); }'
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','user.name','Fixture')
    $null=Invoke-CheckoutGit @('config','user.email','fixture@example.invalid')
    $null=Invoke-CheckoutGit @('config','core.autocrlf','false')
    $null=Invoke-CheckoutGit @('remote','add','origin',(Join-Path $sample 'absent.git'))
    [IO.File]::WriteAllText($code,'first')
    $null=Invoke-CheckoutGit @('add','--','中文 文件.txt')
    $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m','first')
    $first=Invoke-CheckoutGit @('rev-parse','HEAD')
    [IO.File]::WriteAllText($code,'second')
    $null=Invoke-CheckoutGit @('commit','-qam','second','--no-gpg-sign')
    $second=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('update-ref',"refs/remotes/origin/$clean",$first)
    $null=Invoke-CheckoutGit @('update-ref',"refs/remotes/origin/$dirty",$second)
    if ($ReadOnly) { $null=Invoke-CheckoutGit @('branch','local-readonly',$first) }
    else {
        # Keep the active checkout small. The target would add 1,024 paths.
        $null=Invoke-CheckoutGit @('switch','-q','-c',$interrupt)
        $folder=Join-Path $repo '取消验证\共享目录'
        $null=[IO.Directory]::CreateDirectory($folder)
        for ($i=0;$i -lt 1024;$i++) { [IO.File]::WriteAllText("$folder\change-$i.txt","change $i") }
        $null=Invoke-CheckoutGit @('add','--','取消验证')
        $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m','large local switch')
        $null=Invoke-CheckoutGit @('switch','-q','main')
    }
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $probe.Start($start,$repo,[bool]$ReadOnly)
    Wait-CheckoutCondition 'opened main' { (Get-CheckoutCount 'history-complete') -gt 0 }
    if (!$ReadOnly) {
        $refs=(Invoke-CheckoutGit @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/remotes')) -split '\r?\n'
        $button="ref-$([Array]::IndexOf($refs,"refs/heads/$interrupt"))"
        Invoke-CheckoutClick 'side-group-1'
        Wait-CheckoutCondition 'large local branch visible' { Get-CheckoutRegion $button }
        Test-OldSidebarPress $button
        Test-LocalInterruption $button Escape
        Test-LocalInterruption $button Click
        Test-LocalInterruption $button Approved
        Test-CheckoutValue (Get-CheckoutCount 'checkout-trigger') 3 'only two sidebar gestures and one explicit review ran'
        Test-CheckoutValue (Get-CheckoutCount 'plan-ready') 1 'only the requested preview was shown'
        Test-CheckoutValue (Get-CheckoutCount 'plan-confirmed') 1 'only the approved operation was rechecked'
    }
    Invoke-HubTracking $clean 'write-ok'
    if ($ReadOnly) {
        Invoke-CheckoutClick 'close-hub'
        Test-HubLocalSwitch 'local-readonly' $first 'first'
    } else {
        Test-TrackingBranch $clean $first
        Test-CheckoutValue (Invoke-CheckoutGit @('symbolic-ref','HEAD')) "refs/heads/$clean" 'clean worktree switched'
        Test-CheckoutValue ([IO.File]::ReadAllText($code)) 'first' 'worktree bytes followed the selected tip'
        Test-HubLocalSwitch 'main' $second 'second'
        Test-HubLocalSwitch $clean $first 'first'
        Test-TrackingBranch $clean $first
        [IO.File]::WriteAllText($code,'in index')
        $null=Invoke-CheckoutGit @('add','--','中文 文件.txt')
        [IO.File]::WriteAllText($code,'worktree only')
        [IO.File]::WriteAllText("$repo\untracked.tmp",'untracked')
        $index=Invoke-CheckoutGit @('ls-files','--stage')
        Invoke-HubTracking $dirty 'write-ok'
        Test-TrackingBranch $dirty $second
        Test-CheckoutValue (Invoke-CheckoutGit @('symbolic-ref','HEAD')) "refs/heads/$clean" 'dirty worktree stayed on its original branch'
        Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','--stage')) $index 'staged data preserved'
        Test-CheckoutValue ([IO.File]::ReadAllText($code)) 'worktree only' 'working edits preserved'
        Test-CheckoutValue ([IO.File]::ReadAllText("$repo\untracked.tmp")) 'untracked' 'untracked file preserved'
        Invoke-HubTracking $dirty 'write-error'
        Test-CheckoutValue (Get-CheckoutCount 'write-ok') 4 'exactly two creations and two ordinary switches'
        Test-CheckoutValue (Get-CheckoutCount 'checkout-git-done') 2 'both ordinary Git switches completed'
        Test-CheckoutValue (Get-CheckoutCount 'auto-track-start') 3 'two tracking creations and the expected duplicate refusal'
        Test-CheckoutValue (Invoke-CheckoutGit @('stash','list')) '' 'nothing stashed'
    }
    if (Test-Path "$repo\.git\FETCH_HEAD") {throw 'Unexpected remote contact'}
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {
        if ($null -ne $probe.Child) { $report.ExitCode=Close-CheckoutPhase 'remote-tracking' }
    } finally {
        $probe.Dispose()
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report.ExitCode -ne 0) { $report.Passed=$false }
        $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
    }
}
if(!$report.Passed){throw 'Tracking double click failed'}
Write-Host "PASS branch tracking read-only=$ReadOnly $($report.Checks.Count) checks"
