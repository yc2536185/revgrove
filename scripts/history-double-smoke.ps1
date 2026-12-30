#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

# WindowProbe directs all input to the copied build on a private desktop.
# Do not change system click settings or synthesize global modifier keys.
. "$PSScriptRoot\checkout-probe.ps1" -Suite history-double -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
. "$PSScriptRoot\history-probe.ps1"
if (!('SgHistoryMouse' -as [type])) {
    Add-Type -TypeDefinition @'
public static class SgHistoryMouse {
    [System.Runtime.InteropServices.DllImport("user32.dll")]
    public static extern uint GetDoubleClickTime();
}
'@
}
$interval = [int][SgHistoryMouse]::GetDoubleClickTime()
$report.DoubleClickMs = $interval
$report.Cases = [ordered]@{}
$report.Forced = $false

function New-HistoryDoubleFixture {
    $null = Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Graph Fixture')
    $null = Invoke-CheckoutGit @('config','--local','user.email','graph@example.invalid')
    $null = Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    foreach ($n in 1..4) {
        [IO.File]::WriteAllText("$repo\sample.txt","version $n")
        $null = Invoke-CheckoutGit @('add','--','sample.txt')
        $null = Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m',"历史 提交 $n")
    }
}

function Get-HistoryDoubleProof {
    $proof = [ordered]@{
        Branch = Invoke-CheckoutGit @('symbolic-ref','HEAD')
        Head = Invoke-CheckoutGit @('rev-parse','HEAD')
        Main = Invoke-CheckoutGit @('rev-parse','refs/heads/main')
        HeadLog = Invoke-CheckoutGit @('reflog','show','--format=%H %gs','HEAD')
        Status = Invoke-CheckoutGit @('status','--porcelain','--untracked-files=all')
    }
    foreach ($path in '.git\index','.git\config','sample.txt','new.txt') {
        if (Test-Path -LiteralPath "$repo\$path") {
            $proof[$path] = (Get-FileHash -LiteralPath "$repo\$path").Hash
        }
    }
    return ($proof | ConvertTo-Json -Compress)
}

function Wait-DoubleFrame([string[]] $Present, [string[]] $Absent = @()) {
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $Present -Absent $Absent
}

function Wait-DoubleEvent([int] $Start, [string] $Name, [string] $Oid, [int] $Count = 1) {
    Wait-CheckoutCondition "$mode $Count new $Name events for $Oid" {
        $rows = [RevGroveProbe]::ReadRecords($history)
        $found = 0
        for ($i=$Start; $i -lt $rows.Count; $i++) {
            $state = $rows[$i] | ConvertFrom-Json
            if ($state.event -cne $Name) { continue }
            if ($Oid -and $state.selected -cne $Oid) { throw "Wrong commit at $Name in $mode" }
            $found++
        }
        $found -ge $Count
    }
}

function Send-HistoryClicks([string] $Control, [int] $Count = 2, [switch] $Edge) {
    # Take both samples before sending any input. A timeout is a failure,
    # never a reason to retry a click that could already have written a ref.
    $point = @{}
    Wait-CheckoutCondition "$mode stable $Control" {
        $a = Get-CheckoutRegion $Control
        if (!$a -or $a[2] -lt 5 -or $a[3] -lt 5) { return $false }
        [Threading.Thread]::Sleep(90)
        $b = Get-CheckoutRegion $Control
        if (($a -join ',') -cne ($b -join ',')) { return $false }
        $point.X = $b[0]
        $point.Y = $b[1]
        if ($Edge) {
            # The sample is linear. Aim at the outgoing vertical line below
            # the measured node, outside its 7.5 logical pixel hit radius.
            $cell = Get-CheckoutRegion 'graph-row-1'
            if (!$cell -or $cell[3] -lt 24 -or $cell[1] -ne $b[1]) { return $false }
            $point.Y = $cell[1] + [int][Math]::Floor($cell[3]/2) - 2
        }
        return $true
    }
    $start = [RevGroveProbe]::ReadRecords($history).Count
    $clock = [Diagnostics.Stopwatch]::StartNew()
    for ($i=0; $i -lt $Count; $i++) {
        $probe.Click($point.X,$point.Y,$false)
        if ($Count -eq 3 -and $i -eq 1 -and (Get-CheckoutCount 'auto-head-start') -ne 1) {
            throw 'The second node release did not start exactly one action'
        }
    }
    $clock.Stop()
    $report.Clicks.Add("$mode $Control edge=$Edge x=$($point.X) y=$($point.Y) count=$Count ms=$($clock.ElapsedMilliseconds)")
    if ($Count -gt 1 -and $clock.ElapsedMilliseconds -ge $interval) {
        throw "Mouse sequence exceeded the system double-click interval in $mode"
    }
    return $start
}

function Test-HistoryNavigation {
    $reads = Get-CheckoutCount 'diff-ready'
    $start = Send-HistoryClicks 'history-subject-1' 1
    Wait-DoubleEvent $start 'visit' $oids[1]
    Wait-CheckoutCondition 'single click loaded Diff' { (Get-CheckoutCount 'diff-ready') -gt $reads }
    $start = [RevGroveProbe]::ReadRecords($history).Count
    $probe.Key(0x7B)
    Wait-DoubleEvent $start 'reveal-selection' $oids[1]
    Invoke-CheckoutClick 'history-subject-1' -Secondary
    Wait-DoubleFrame @('commit-rail','copy-id')
    $probe.Key(27)
    Wait-DoubleFrame @('history-select','graph-label-0') @('commit-rail')
    Invoke-CheckoutClick 'graph-label-0'
    Wait-DoubleFrame @('graph-close','graph-endpoint-1')
    Invoke-CheckoutClick 'graph-close'
    Wait-DoubleFrame @('graph-selected-node-1') @('graph-close')
    $start = Send-HistoryClicks 'graph-selected-node-1' 1
    Wait-DoubleEvent $start 'graph-node' $oids[1]
    Wait-DoubleFrame @('graph-close','graph-endpoint-1')
    Invoke-CheckoutClick 'graph-close'
    Wait-DoubleFrame @('graph-selected-node-1') @('graph-close')
    $start = Send-HistoryClicks 'graph-selected-node-1' -Edge
    Wait-DoubleEvent $start 'graph-line' $oids[2] 2
    $start = Send-HistoryClicks 'history-author-1'
    Wait-DoubleEvent $start 'visit' $oids[1] 2
    Invoke-CheckoutClick 'history-select'
    Wait-DoubleFrame @('history-mark-done','history-subject-2')
    $start = Send-HistoryClicks 'history-subject-2'
    Wait-DoubleEvent $start 'marked' '' 2
    Invoke-CheckoutClick 'history-mark-done'
    Wait-DoubleFrame @('history-select','history-subject-2') @('history-mark-done')
    Test-CheckoutValue (Get-CheckoutCount 'auto-head-start') 0 'no writes from browsing, F12, menu, badge, line, author or marks'
    Test-CheckoutValue (Get-HistoryDoubleProof) $before 'ordinary browsing preserved HEAD, index and working files'
    Test-CheckoutValue (Invoke-CheckoutGit @('show-ref')) $refs 'ordinary browsing preserved refs'
}

function Test-HistoryDoubleWindow {
    $app = New-CheckoutProcess $exe
    $app.Environment['REVGROVE_DATA_DIR'] = "$phase\data"
    $app.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $app.Environment['REVGROVE_TIMINGS'] = $events
    $app.Environment['REVGROVE_HISTORY_TRACE'] = $history
    $probe.Start($app,$repo,($mode -eq 'ReadOnly'))
    Wait-CheckoutCondition "$mode full history and Diff" {
        $null -ne $probe.WindowMs -and (Get-CheckoutCount 'history-complete') -gt 0 -and (Get-CheckoutCount 'diff-ready') -gt 0
    }
    Test-CheckoutValue ($probe.Title.Contains('只读')) ($mode -eq 'ReadOnly') "$mode launch mode"
    $probe.Resize([int](1460*$probe.PixelScale()),[int](920*$probe.PixelScale()))
    Wait-DoubleFrame @('history-subject-2','history-author-1','graph-row-1','graph-label-0','history-select')
    $initial = [RevGroveProbe]::ReadRecords($history) | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object event -CEQ 'complete' | Select-Object -Last 1
    if (!$initial -or $initial.graph -ne 4 -or $initial.first -cne $oids[0] -or $initial.last -cne $oids[3]) {
        throw "Unexpected fixture history in $mode"
    }
    if ($mode -eq 'Subject') { Test-HistoryNavigation }
    $beforeLoad = Get-CheckoutCount 'history-complete'
    if ($mode -eq 'Node') {
        # The third press must neither start another job nor open the inspector.
        Invoke-CheckoutStep 'history-subject-2' 'diff-ready'
        Wait-DoubleFrame @('graph-selected-node-2')
        $start = Send-HistoryClicks 'graph-selected-node-2' 3
        Wait-DoubleEvent $start 'graph-node' $oids[2]
    } else {
        $start = Send-HistoryClicks 'history-subject-2'
        if ($mode -eq 'ReadOnly') {
            Wait-DoubleEvent $start 'visit' $oids[2] 2
            Test-CheckoutValue (Get-CheckoutCount 'auto-head-start') 0 'read-only double click only browsed'
            return
        }
        Wait-DoubleEvent $start 'visit' $oids[2]
    }
    $result = if ($mode -eq 'Collision') { 'write-error' } else { 'write-ok' }
    Wait-CheckoutCondition "$mode $result and refresh" {
        (Get-CheckoutCount $result) -ge 1 -and (Get-CheckoutCount 'history-complete') -gt $beforeLoad
    }
    if ($mode -eq 'Node') {
        [Threading.Thread]::Sleep($interval + 150)
        if (Get-CheckoutRegion 'graph-close') { throw 'Delayed single-click inspector covered a node double click' }
    }
}

function Test-ExistingGraphTip {
    $other = Join-Path $sample 'occupied graph tip'
    $named = 'team/已有'
    $object = $oids[2]
    $destination = $named
    if ($mode -eq 'Current') {
        $object = $oids[0]
    } elseif ($mode -eq 'Temporary') {
        $destination = $branch
        $null = Invoke-CheckoutGit @('branch','--no-track','--',$branch,$object)
    } else {
        $null = Invoke-CheckoutGit @('branch','--no-track','--',$named,$object)
        switch ($mode) {
            'NamedNode' { $null = Invoke-CheckoutGit @('branch','--no-track','--',$branch,$object) }
            'Occupied' { $null = Invoke-CheckoutGit @('worktree','add','-q','--',$other,$named) }
            'Choice' {
                $null = Invoke-CheckoutGit @('branch','--no-track','--','other',$object)
                # A name containing the full ID is not a tip at this commit.
                $null = Invoke-CheckoutGit @('branch','--no-track','--',"saved/$object",$oids[0])
            }
            'LocalEdits' { [IO.File]::WriteAllText("$repo\new.txt",'keep local changes') }
        }
    }
    $null = Invoke-CheckoutGit @('tag','same-tip',$object)
    $null = Invoke-CheckoutGit @('update-ref','refs/remotes/origin/other',$object)
    $before = Get-HistoryDoubleProof
    $refs = Invoke-CheckoutGit @('show-ref')
    $app = New-CheckoutProcess $exe
    $app.Environment['REVGROVE_DATA_DIR'] = "$phase\data"
    $app.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $app.Environment['REVGROVE_TIMINGS'] = $events
    $app.Environment['REVGROVE_HISTORY_TRACE'] = $history
    $probe.Start($app,$repo)
    Wait-CheckoutCondition "$mode initial load" {
        (Get-CheckoutCount 'history-complete') -gt 0 -and (Get-CheckoutCount 'diff-ready') -gt 0
    }
    Wait-DoubleFrame @('history-subject-2','history-subject-0','side-group-1')
    if ($mode -eq 'NamedNode') {
        Invoke-CheckoutStep 'history-subject-2' 'diff-ready'
        Wait-DoubleFrame @('graph-selected-node-2')
        $null = Send-HistoryClicks 'graph-selected-node-2'
    } elseif ($mode -eq 'Current') {
        Wait-DoubleFrame @('graph-selected-node-0')
        $null = Send-HistoryClicks 'graph-selected-node-0'
    } else {
        $null = Send-HistoryClicks 'history-subject-2'
    }
    switch ($mode) {
        'Current' {
            Wait-CheckoutCondition 'current tip is a no-op' { (Get-CheckoutCount 'graph-branch-current') -eq 1 }
        }
        'Choice' {
            Wait-CheckoutCondition 'ambiguous local tips require a choice' {
                (Get-CheckoutCount 'graph-branch-choose') -eq 1 -and (Get-CheckoutCount 'refs-ready') -ge 1
            }
            Wait-DoubleFrame @('hub-row-0','hub-row-1')
            if (Get-CheckoutRegion 'hub-row-2') { throw 'Graph chooser included an unrelated branch.' }
            Test-CheckoutValue (Get-HistoryDoubleProof) $before 'chooser leaves the original checkout unchanged'
            Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'chooser waits for an explicit choice'
            $candidates = (Invoke-CheckoutGit @('for-each-ref','--sort=refname','--points-at',$object,'--format=%(refname)','refs/heads')) -split '\r?\n'
            $row = [Array]::IndexOf($candidates,"refs/heads/$named")
            if ($candidates.Count -ne 2 -or $row -lt 0) { throw 'Invalid local tip selection sample.' }
            Invoke-CheckoutClick "hub-row-$row" -Double
            Wait-CheckoutCondition 'explicit choice switched once and closed the chooser' {
                (Get-CheckoutCount 'write-ok') -eq 1 -and (Get-CheckoutCount 'checkout-ready') -eq 1 -and
                !(Get-CheckoutRegion 'close-hub')
            }
            Test-CheckoutValue (Invoke-CheckoutGit @('symbolic-ref','HEAD')) "refs/heads/$named" 'selected branch only'
            Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $object 'selected exact tip'
            Test-CheckoutValue ([IO.File]::ReadAllText("$repo\sample.txt")) 'version 2' 'selected exact content'
        }
        'Occupied' {
            Wait-CheckoutCondition 'verified linked worktree opened' {
                (Get-CheckoutCount 'worktree-open-verified') -eq 1 -and (Get-CheckoutRegion 'tab-current-1')
            }
            Test-CheckoutValue (Invoke-CheckoutGit @('-C',$other,'symbolic-ref','HEAD')) "refs/heads/$named" 'linked tip unchanged'
        }
        'LocalEdits' {
            Wait-CheckoutCondition 'existing branch with edits still uses review' { (Get-CheckoutCount 'plan-ready') -eq 1 }
            Wait-DoubleFrame @('plan-confirm','plan-cancel')
            Invoke-CheckoutClick 'plan-cancel'
            Wait-DoubleFrame @('history-subject-2') @('plan-confirm')
        }
        default {
            Wait-CheckoutCondition "$mode selected an existing local tip" {
                (Get-CheckoutCount 'checkout-ready') -eq 1 -and (Get-CheckoutCount 'write-ok') -eq 1
            }
            Test-CheckoutValue (Invoke-CheckoutGit @('symbolic-ref','HEAD')) "refs/heads/$destination" "$mode exact branch"
            Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $object "$mode exact commit"
            Test-CheckoutValue ([IO.File]::ReadAllText("$repo\sample.txt")) 'version 2' "$mode exact content"
        }
    }
    Test-CheckoutValue (Get-CheckoutCount 'auto-head-start') 0 "$mode never creates a temporary branch"
    Test-CheckoutValue (Get-CheckoutCount 'write-error') 0 "$mode no failed writes"
    Test-CheckoutValue (Invoke-CheckoutGit @('show-ref')) $refs "$mode no new or rewritten refs"
    if ($mode -in 'Current','Occupied','LocalEdits') {
        Test-CheckoutValue (Get-HistoryDoubleProof) $before "$mode original checkout unchanged"
        Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 "$mode no successful write"
    }
    $report.Cases[$mode] = @{ Oid=$object; Existing=$true; Refs=$refs }
}

function Test-DuplicateHeadRemoval {
    # The tip is not merged into main. Another branch checked out in
    # a linked worktree holds the exact commit. Neither checkout may move.
    $keeper = 'team/retained'
    $other = Join-Path $sample 'linked keeper'
    $null = Invoke-CheckoutGit @('switch','-q','-c',$keeper)
    [IO.File]::WriteAllText("$repo\sample.txt",'keeper content')
    $null = Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-am','unique tip')
    $tip = Invoke-CheckoutGit @('rev-parse','HEAD')
    $branch = 'head-' + $tip.Substring(0,12)
    $null = Invoke-CheckoutGit @('switch','-q','main')
    $null = Invoke-CheckoutGit @('branch','--no-track','--',$branch,$tip)
    $null = Invoke-CheckoutGit @('worktree','add','-q','--',$other,$keeper)
    $before = Get-HistoryDoubleProof
    $otherIndex = Invoke-CheckoutGit @('-C',$other,'rev-parse','--path-format=absolute','--git-path','index')
    $otherDigest = (Get-FileHash -LiteralPath $otherIndex).Hash
    Start-CheckoutWindow $repo
    Invoke-CheckoutClick 'side-group-0'
    Wait-DoubleFrame @('wt-0','wt-1')
    if ((Get-CheckoutRegion 'wt-1')[1] -ge (Get-CheckoutRegion 'wt-0')[1]) {
        throw 'Grouped worktree must precede the plain branch'
    }
    Invoke-CheckoutClick 'wt-1'
    Wait-DoubleFrame @('side-tree-selected')
    Test-CheckoutValue (Get-CheckoutRegion 'side-tree-selected')[1] (Get-CheckoutRegion 'wt-1')[1] 'selection follows original tree identity'
    Invoke-CheckoutClick 'side-group-1'
    Wait-DoubleFrame @('ref-folder-4','ref-0','ref-1') @('ref-2')
    if ((Get-CheckoutRegion 'ref-folder-4')[1] -ge (Get-CheckoutRegion 'ref-0')[1]) {
        throw 'Folder must precede both single branches'
    }
    Invoke-CheckoutClick 'ref-folder-4'
    Wait-DoubleFrame @('ref-2')
    if ((Get-CheckoutRegion 'ref-2')[1] -ge (Get-CheckoutRegion 'ref-0')[1]) {
        throw 'Expanded folder child must remain with its parent'
    }
    Open-CheckoutBranch "refs/heads/$branch"
    Invoke-CheckoutStep 'delete-branch' 'plan-ready'
    Wait-DoubleFrame @('plan-confirm')
    Confirm-Checkout
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list',$branch)) '' 'only the duplicate name disappeared'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',"refs/heads/$keeper")) $tip 'keeper tip unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$other,'symbolic-ref','HEAD')) "refs/heads/$keeper" 'linked checkout unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath $otherIndex).Hash $otherDigest 'linked index unchanged'
    Test-CheckoutValue ([IO.File]::ReadAllText("$other\sample.txt")) 'keeper content' 'linked file unchanged'
    Test-CheckoutValue (Get-HistoryDoubleProof) $before 'main HEAD, reflog, index, config and files unchanged'
    $report.Cases[$mode] = @{ Removed=$branch; Retained=$keeper; Target=$tip }
}

function Assert-HistoryDoubleResult {
    $starts = [int]($mode -ne 'ReadOnly')
    $writes = [int]($mode -notin 'Collision','ReadOnly')
    Test-CheckoutValue (Get-CheckoutCount 'auto-head-start') $starts "$mode exact action count"
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') $writes "$mode exact success count"
    Test-CheckoutValue (Get-CheckoutCount 'write-error') ($starts-$writes) "$mode exact failure count"
    $expectedRefs = if ($writes) { "$($oids[2]) refs/heads/$branch" + [char]10 + $refs } else { $refs }
    $actualRefs = (Invoke-CheckoutGit @('show-ref')).Replace([string][char]13,'')
    Test-CheckoutValue $actualRefs $expectedRefs "$mode exact local references including full OIDs"
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/heads/main')) $oids[0] "$mode main unchanged"
    if ($mode -in 'Subject','Node') {
        Test-CheckoutValue (Invoke-CheckoutGit @('symbolic-ref','HEAD')) "refs/heads/$branch" "$mode switched branch"
        Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $oids[2] "$mode checked out exact commit"
        Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain','--untracked-files=all')) '' "$mode clean index and files"
        Test-CheckoutValue ([IO.File]::ReadAllText("$repo\sample.txt")) 'version 2' "$mode materialized file"
    } else {
        Test-CheckoutValue (Get-HistoryDoubleProof) $before "$mode preserved HEAD, reflog, index, config and files"
    }
    $report.Cases[$mode].Refs = $actualRefs
    $report.Cases[$mode].After = Get-HistoryDoubleProof | ConvertFrom-Json
}

try {
    $base = $repo
    foreach ($mode in 'ReadOnly','Subject','Node','Dirty','Collision','Duplicate',
                       'Current','NamedNode','NamedSubject','Temporary','Occupied','Choice','LocalEdits') {
        if ($mode -ne 'ReadOnly') { $probe = [RevGroveProbe]::new() }
        $repo = Join-Path $base $mode
        $phase = Join-Path $run $mode
        $layout = Join-Path $phase 'layout.json'
        $events = Join-Path $phase 'events.tsv'
        $history = Join-Path $phase 'history.jsonl'
        try {
            $null = New-Item -ItemType Directory -Path $repo,"$phase\data"
            New-HistoryDoubleFixture
            if ($mode -eq 'Duplicate') {
                Test-DuplicateHeadRemoval
                continue
            }
            $oids = (Invoke-CheckoutGit @('rev-list','HEAD')) -split '\r?\n'
            $branch = 'head-' + $oids[2].Substring(0,12)
            if ($mode -in 'Current','NamedNode','NamedSubject','Temporary','Occupied','Choice','LocalEdits') {
                Test-ExistingGraphTip
                continue
            }
            if ($mode -eq 'Dirty') {
                [IO.File]::WriteAllText("$repo\sample.txt",'staged')
                $null = Invoke-CheckoutGit @('add','--','sample.txt')
                [IO.File]::WriteAllText("$repo\sample.txt",'unsaved work')
                [IO.File]::WriteAllText("$repo\new.txt",'untracked')
            } elseif ($mode -eq 'Collision') {
                $null = Invoke-CheckoutGit @('branch',$branch,$oids[1])
            }
            $before = Get-HistoryDoubleProof
            $refs = (Invoke-CheckoutGit @('show-ref')).Replace([string][char]13,'')
            $report.Cases[$mode] = [ordered]@{ Oids=$oids; Branch=$branch; Before=($before | ConvertFrom-Json) }
            Test-HistoryDoubleWindow
        } finally {
            try {
                if ($null -ne $probe.Child) { $report.ExitCode = Close-CheckoutPhase $mode }
            } finally {
                $probe.Dispose()
                $report.Forced = $report.Forced -or $probe.Forced
            }
        }
        Assert-HistoryDoubleResult
    }
    $report.Passed = !$report.Forced -and $report.ExitCode -eq 0
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    $report | ConvertTo-Json -Depth 9 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
if (!$report.Passed) { throw "Unexpected window shutdown. See $run" }
Write-Host "PASS HistoryDouble $($report.Checks.Count) checks. See $run."
