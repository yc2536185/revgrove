#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Ordinary','ReadOnly')] [string] $Case = 'All',
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Requires Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path "$PSScriptRoot\WindowProbe.cs" }
. "$PSScriptRoot\history-probe.ps1"

function New-MarksFixture {
    $null = Invoke-CheckoutGit @('init','-q','--template=','-b','main','.')
    # Build a real merge at displayed row 4, with independent commits at
    # positions 5 and 6. Neither parent is included in the sparse query.
    $stream = [Text.StringBuilder]::new()
    for ($i=107; $i -ge 0; $i--) {
        $title = if ($i % 3 -eq 1) { "zxqmark $i" } else { "other $i" }
        $text = "sample $i"
        $null = $stream.AppendLine('commit refs/heads/main').AppendLine("mark :$($i+1)")
        $null = $stream.AppendLine("committer Fixture <fixture@example.invalid> $(1700000107-$i) +0000")
        $null = $stream.AppendLine("data $($title.Length)").AppendLine($title)
        if ($i -lt 107) {
            $parent = if ($i -eq 5) { 8 } else { $i+2 }
            $null = $stream.AppendLine("from :$parent")
        }
        if ($i -eq 4) { $null = $stream.AppendLine('merge :7') }
        $null = $stream.AppendLine('M 100644 inline sample.txt').AppendLine("data $($text.Length)").AppendLine($text).AppendLine()
    }
    $info = New-CheckoutProcess $git
    $info.ArgumentList.Add('fast-import')
    $info.ArgumentList.Add('--quiet')
    $info.RedirectStandardInput = $true
    $child = [Diagnostics.Process]::Start($info)
    try {
        $bytes = [Text.Encoding]::UTF8.GetBytes($stream.ToString().Replace([Environment]::NewLine,[string][char]10))
        try { $child.StandardInput.BaseStream.Write($bytes,0,$bytes.Length) }
        finally { $child.StandardInput.Close() }
        $child.WaitForExit()
        if ($child.ExitCode) { throw 'Fast-import failed.' }
    } finally { $child.Dispose() }
    $null = Invoke-CheckoutGit @('reset','--hard','--quiet','HEAD')
}

function Get-MarksProof {
    $snapshot = [ordered]@{
        Head=Invoke-CheckoutGit @('symbolic-ref','HEAD')
        Refs=Invoke-CheckoutGit @('show-ref','--head')
        Log=Invoke-CheckoutGit @('reflog','show','--all','--format=%H %gs')
        Status=Invoke-CheckoutGit @('status','--porcelain','--untracked-files=all')
    }
    foreach ($name in '.git\index','.git\config','sample.txt') {
        $snapshot[$name] = (Get-FileHash -LiteralPath (Join-Path $repo $name)).Hash
    }
    $snapshot | ConvertTo-Json -Compress
}

function Wait-MarksEvent([int]$Start, [string]$Name) {
    $result = @{}
    Wait-CheckoutCondition "fresh $Name" {
        if (!(Test-Path -LiteralPath $history)) { return $false }
        $records = [RevGroveProbe]::ReadRecords($history)
        for ($i=$Start; $i -lt $records.Count; $i++) {
            $state = $records[$i] | ConvertFrom-Json -AsHashtable
            if ($state.event -ceq $Name) {
                $result.State = $state
                return $true
            }
            if ($state.event -in 'visit','marked','marked-compare') {
                throw "Unexpected $($state.event) before $Name"
            }
        }
        return $false
    }
    return $result.State
}

function Wait-MarksLayout([string[]]$Present, [string[]]$Absent=@(), [string]$Focused='') {
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $Present -Absent $Absent -Focused $Focused
}

function Get-MarksStep([int]$Height, [int]$First, [int]$Second) {
    Get-SgHistoryPageStep $probe $layout $TimeoutSeconds $Height $First $Second
}

function Assert-Marks([int]$Key, [int]$Anchor, [int]$Cursor, [switch]$Shift) {
    $start = [RevGroveProbe]::ReadRecords($history).Count
    if (!$Key) { Invoke-CheckoutClick 'history-select' }
    else { $probe.MarkKey($Key, $Shift.IsPresent, $history) }

    $state = Wait-MarksEvent $start 'marked'
    $row = $visible[$Cursor]
    $first = [math]::Min($Anchor,$Cursor)
    $last = [math]::Max($Anchor,$Cursor)
    $expected = @($oids[$visible[($first..$last)]])
    $count = $expected.Count
    if ($state.visible -ne $visible.Count -or $state.marked -ne $count -or
        ($state.marked_ids -join ',') -cne ($expected -join ',') -or
        $state.marked_cursor -cne $oids[$row] -or $state.selected -cne $single -or $state.base -or $state.compared) {
        throw "Incorrect marked range or single selection after VK $Key, Shift=$Shift, got $($state.marked), expected $count. $($probe.Diagnostics('history-marks',$layout)). See $history"
    }

    $present = @('history-mark-done',"history-mark-count-$count",'rail-history',"commit-$row")
    $absent = @('history-select')
    if ($readOnly) { $absent += 'history-mark-mail','history-mark-replay' }
    else {
        $present += 'history-mark-mail'
        if ($count -ge 2 -and $count -le 64) { $present += 'history-mark-replay' }
        else { $absent += 'history-mark-replay' }
    }
    Wait-MarksLayout $present $absent
    $proof = @{}
    Wait-CheckoutCondition "row $row fully painted with $count marks" {
        $f = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $rail = $f['rail-history']
        $box = $f["commit-$row"]
        if (!$rail -or !$box -or !$f.Contains("history-mark-count-$count")) { return $false }
        $top = $box[1] - $box[3]/2 - ($rail[1] - $rail[3]/2)
        if ($top -lt -2 -or $top + $box[3] -gt $rail[3]+2) { return $false }
        $proof.Bounds = $box
        $proof.Rail = $rail
        return $true
    }
    $ticks = [RevGroveProbe]::ReadRecords($history)
    $changes = @($ticks[$start..($ticks.Count-1)] | Where-Object { $_ -match '"event":"(visit|marked|marked-compare)"' })
    if ($changes.Count -ne 1) { throw "Expected one selection change for VK $Key." }
    $report.Moves.Add([ordered]@{
        Key=$Key; Shift=$Shift.IsPresent; Anchor=$oids[$visible[$Anchor]]; Cursor=$state.marked_cursor
        Count=$count; First=$expected[0]; Last=$expected[-1]; Bounds=$proof.Bounds; Rail=$proof.Rail
    })
}

function Assert-MarksStay([string]$Reason, [int]$Key, [string[]]$Present) {
    Wait-MarksLayout $Present
    $start = [RevGroveProbe]::ReadRecords($history).Count
    $probe.Key($Key)
    Start-Sleep -Milliseconds 320
    Wait-MarksLayout $Present
    $records = [RevGroveProbe]::ReadRecords($history)
    for ($i=$start; $i -lt $records.Count; $i++) {
        if (($records[$i] | ConvertFrom-Json).event -in 'visit','marked','marked-compare') {
            throw "Selection moved during $Reason."
        }
    }
    $report.Checks.Add("protected $Reason")
}

function Test-HistoryMarks([string] $Mode) {
    . "$PSScriptRoot\checkout-probe.ps1" -Suite history-marks -RustExe $script:RustExe -TimeoutSeconds $script:TimeoutSeconds
    $history = Join-Path $run 'history.jsonl'
    $readOnly = $Mode -eq 'ReadOnly'
    $report.Mode = $Mode
    $report.Moves = [Collections.Generic.List[object]]::new()
    try {
        New-MarksFixture
        $before = Get-MarksProof
        $app = New-CheckoutProcess $exe
        $app.Environment['REVGROVE_DATA_DIR'] = "$run\data"
        $app.Environment['REVGROVE_UI_LAYOUT'] = $layout
        $app.Environment['REVGROVE_TIMINGS'] = $events
        $app.Environment['REVGROVE_HISTORY_TRACE'] = $history
        $probe.Start($app,$repo,$readOnly)
        $initial = Wait-MarksEvent 0 'complete'
        Wait-MarksLayout @('history-select','rail-history','commit-0','commit-1')
        $probe.Observe()
        if ($probe.Title.Contains('只读') -ne $readOnly) { throw 'Unexpected application mode.' }

        $order = if ($initial.topo) { '--topo-order' } else { '--date-order' }
        $oids = (Invoke-CheckoutGit @('rev-list',$order,'HEAD')) -split '\r?\n'
        $visible = @(0..107)
        if ($initial.visible -ne 108 -or $oids.Count -ne 108 -or $initial.first -cne $oids[0] -or
            $initial.last -cne $oids[-1] -or $initial.graph -ne 108) { throw 'Unexpected history.' }
        $merge = (Invoke-CheckoutGit @('rev-list','--parents','-1',$oids[4])) -split ' '
        if ($merge.Count -ne 3 -or $merge -cnotcontains $oids[5] -or $merge -cnotcontains $oids[6]) {
            throw 'Unexpected merge or parent order.'
        }
        $report.Merge = $merge

        $start = [RevGroveProbe]::ReadRecords($history).Count
        Invoke-CheckoutClick 'commit-1'
        $single = $oids[1]
        Test-CheckoutValue (Wait-MarksEvent $start 'visit').selected $single 'initial single commit'
        Assert-Marks 0 1 1
        $small = Get-MarksStep 620 0 1
        Assert-MarksStay 'plain PageDown in multi-selection' 34 @('history-mark-count-1','commit-1')
        Assert-Marks 34 1 (1+$small) -Shift
        Assert-Marks 34 1 (1+2*$small) -Shift
        Assert-Marks 33 1 (1+$small) -Shift
        Assert-Marks 33 1 1 -Shift
        Assert-Marks 33 1 0 -Shift
        Assert-Marks 35 1 107 -Shift
        Assert-Marks 36 0 0
        Assert-Marks 35 107 107
        Assert-Marks 36 107 0 -Shift
        Assert-Marks 36 0 0
        Invoke-CheckoutClick 'history-mark-copy'
        Assert-MarksStay 'copy menu' 35 @('commit-rail','copy-id','copy-subject','history-mark-count-1')
        $probe.Key(27)
        Wait-MarksLayout @('history-mark-done','diff-first-change') @('copy-id','commit-rail')
        $cell = @{}
        Wait-CheckoutCondition 'painted Diff cell' {
            $f = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
            $name = $f.Keys | Where-Object { $_ -match '^diff-cell-\d+$' -and $f[$_][3] -gt 10 } | Select-Object -First 1
            if (!$name) { return $false }
            $cell.Box = $f[$name]
            return $true
        }
        $probe.Click($cell.Box[0],$cell.Box[1],$false)
        Assert-MarksStay 'Diff body' 35 @('history-mark-count-1','commit-0','diff-first-change')
        Invoke-CheckoutClick 'history-mark-done'
        Wait-MarksLayout @('history-select','commit-1') @('history-mark-done')
        Assert-MarksStay 'single-selection End' 35 @('history-select','commit-1')

        Invoke-CheckoutClick 'history-focus'
        Wait-MarksLayout @('history-restore','commit-0','commit-1') @('history-focus')
        Assert-Marks 0 1 1
        $large = Get-MarksStep 992 0 1
        if ($large -le $small) { throw 'A taller graph did not increase the step.' }
        Assert-Marks 34 1 (1+$large) -Shift
        Assert-Marks 33 1 1 -Shift
        Invoke-CheckoutClick 'history-mark-done'
        Wait-MarksLayout @('history-select','history-restore') @('history-mark-done')
        Invoke-CheckoutClick 'history-restore'
        Wait-MarksLayout @('history-focus','history-select') @('history-restore')

        Invoke-CheckoutClick 'history-search-mode'
        Invoke-CheckoutClick '已加载'
        $start = [RevGroveProbe]::ReadRecords($history).Count
        Send-SgHistoryQuery $probe $layout $TimeoutSeconds 'zxqmark'
        $filtered = Wait-MarksEvent $start 'filtered'
        $visible = @(1..107 | Where-Object { $_ % 3 -eq 1 })
        if ($filtered.visible -ne $visible.Count -or $filtered.first -cne $oids[1] -or
            $filtered.last -cne $oids[106] -or $filtered.selected -cne $single) {
            throw 'Unexpected sparse result.'
        }
        Wait-MarksLayout @('history-select','history-clear','commit-1','commit-4') @('graph-row-1','commit-2')
        Assert-Marks 0 0 0
        $step = Get-MarksStep 620 1 4
        $report.Steps = @($small,$large,$step)
        Assert-Marks 34 0 $step -Shift
        Assert-Marks 34 0 ([math]::Min($visible.Count-1, 2*$step)) -Shift
        Assert-Marks 36 0 0
        Assert-Marks 40 1 1
        Assert-Marks 35 1 ($visible.Count-1) -Shift
        Assert-Marks 36 1 0 -Shift

        Invoke-CheckoutClick 'history-search'
        Wait-MarksLayout @('history-mark-count-2','history-search') -Focused 'history-search'
        Assert-MarksStay 'search field' 35 @('history-mark-count-2','text-input-ready')
        $start = [RevGroveProbe]::ReadRecords($history).Count
        $probe.Text('x')
        $none = Wait-MarksEvent $start 'filtered'
        if ($none.visible -ne 0 -or $null -ne $none.marked -or $none.selected) {
            throw 'Refiltering retained a stale selection.'
        }
        Wait-MarksLayout @('history-clear') @('history-mark-done','commit-1')
        Invoke-CheckoutClick 'history-clear'
        Wait-MarksLayout @('history-select','commit-0') @('history-mark-done','history-clear')
        $visible = @(0..107)
        $single = $oids[0]
        Assert-Marks 0 0 0
        Assert-Marks 35 0 107 -Shift
        $start = [RevGroveProbe]::ReadRecords($history).Count
        $probe.Key(13)
        $comparison = Wait-MarksEvent $start 'marked-compare'
        if ($comparison.base -cne $oids[107] -or $comparison.selected -cne $oids[0] -or
            ($comparison.compared -join ',') -cne ($oids[107],$oids[0] -join ',')) {
            throw 'Unexpected comparison order.'
        }
        Wait-MarksLayout @('history-select','commit-0') @('history-mark-done')
        Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no write action'
        $report.ExitCode = Close-CheckoutPhase $Mode
        Test-CheckoutValue ((Get-MarksProof) -ceq $before) $true 'unchanged HEAD, refs, reflogs, index, configuration and files'
        $report.Passed = $true
    } catch {
        $report.Failure = $_.Exception.Message
        throw
    } finally {
        try {
            if ($null -ne $probe.Child -and !$report.Contains('Closures')) {
                $report.ExitCode = Close-CheckoutPhase $Mode
            }
        } finally {
            $probe.Dispose()
            $report.Forced = $probe.Forced
            if ($report.Forced -or $report.ExitCode -ne 0) { $report.Passed = $false }
            $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8NoBOM
        }
    }
    if (!$report.Passed) { throw "Window did not exit normally. See $run" }
    Write-Host "PASS $Mode $($report.Moves.Count) moves. See $run"
}

foreach ($mode in 'Ordinary','ReadOnly') {
    if ($Case -eq 'All' -or $Case -eq $mode) { Test-HistoryMarks $mode }
}
