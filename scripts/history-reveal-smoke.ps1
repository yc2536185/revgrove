#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Ordinary','ReadOnly')] [string] $Case = 'All',
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

# Only the copied executable on WindowProbe's private desktop receives input.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. "$PSScriptRoot\history-probe.ps1"

function New-RevealFixture {
    $null = Invoke-CheckoutGit @('init','-q','--template=','-b','main','.')
    # 120 serial commits above a 32-way merge. The first 120 nodes must be
    # in lane zero in both traversal orders. Every other row matches zxqhit.
    $stream = [Text.StringBuilder]::new()
    foreach ($n in 1..154) {
        $title = if ($n -gt 34 -and $n % 2) { "zxqhit $n" } else { "other $n" }
        $text = (1..48 | ForEach-Object { "sample $n line $_" }) -join "`n"
        $null = $stream.AppendLine('commit refs/heads/main').AppendLine("mark :$n")
        $null = $stream.AppendLine("committer Fixture <fixture@example.invalid> $(1700000000+$n) +0000")
        $null = $stream.AppendLine("data $($title.Length)").AppendLine($title)
        if ($n -eq 34) {
            $null = $stream.AppendLine('from :2')
            foreach ($parent in 3..33) { $null = $stream.AppendLine("merge :$parent") }
        } elseif ($n -gt 34) {
            $null = $stream.AppendLine("from :$($n-1)")
        } elseif ($n -gt 1) {
            $null = $stream.AppendLine('from :1')
        }
        $null = $stream.AppendLine('M 100644 inline sample.txt').AppendLine("data $($text.Length)").AppendLine($text).AppendLine()
    }
    $info = New-CheckoutProcess $git
    $info.ArgumentList.Add('fast-import')
    $info.ArgumentList.Add('--quiet')
    $info.RedirectStandardInput = $true
    $child = [Diagnostics.Process]::Start($info)
    try {
        $bytes = [Text.Encoding]::UTF8.GetBytes($stream.ToString().Replace("`r`n","`n"))
        try { $child.StandardInput.BaseStream.Write($bytes,0,$bytes.Length) }
        finally { $child.StandardInput.Close() }
        $child.WaitForExit()
        if ($child.ExitCode) { throw 'Fixture fast-import failed.' }
    } finally { $child.Dispose() }
    $null = Invoke-CheckoutGit @('reset','--hard','--quiet','HEAD')
}

function Get-RevealProof {
    $proof = [ordered]@{
        Head = Invoke-CheckoutGit @('symbolic-ref','HEAD')
        Refs = Invoke-CheckoutGit @('show-ref','--head')
        Reflog = Invoke-CheckoutGit @('reflog','show','--all','--format=%H %gs')
        Status = Invoke-CheckoutGit @('status','--porcelain','--untracked-files=all')
    }
    foreach ($name in '.git\index','.git\config','sample.txt') {
        $proof[$name] = (Get-FileHash -LiteralPath (Join-Path $repo $name)).Hash
    }
    $proof | ConvertTo-Json -Compress
}

function Wait-RevealFrame([string[]] $Present, [string[]] $Absent=@(), [string] $Focused='') {
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $Present -Absent $Absent -Focused $Focused
}

function Invoke-RevealAction([string] $Name, [scriptblock] $Action) {
    $start = if (Test-Path -LiteralPath $history) { [RevGroveProbe]::ReadRecords($history).Count } else { 0 }
    & $Action
    $result = @{}
    Wait-CheckoutCondition "fresh $Name" {
        if (!(Test-Path -LiteralPath $history)) { return $false }
        $records = [RevGroveProbe]::ReadRecords($history)
        for ($i=$start; $i -lt $records.Count; $i++) {
            $state = $records[$i] | ConvertFrom-Json -AsHashtable
            if ($state.event -ceq $Name) {
                $result.State = $state
                return $true
            }
            if ($state.event -in 'visit','marked','marked-compare','recalled','reveal-selection','locate','jump') {
                throw "Unexpected $($state.event) before $Name"
            }
        }
        return $false
    }
    return $result.State
}

function Test-RevealWidth([int] $Width, [switch] $Filtered) {
    $scale = $probe.PixelScale()
    $probe.Resize([int]($Width*$scale),[int](755*$scale))
    $controls = @('history-top','history-reveal','history-select')
    if ($Filtered) { $controls += 'history-locate' }
    $controls += 'graph-relations'
    $measure = @{ Last='' }
    Wait-CheckoutCondition "visible and separate controls at $Width, filtered=$Filtered" {
        $f = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $client = $probe.ClientSizeDips()
        $edge = $f['preferences']
        if ([math]::Abs($client[0]-$Width) -gt 30) { return $false }
        if (!$edge -or [math]::Abs($client[0]-$edge[0]-$edge[2]/2) -gt 16) { return $false }
        $right = 0
        $boxes = [ordered]@{}
        foreach ($id in $controls) {
            $box = $f[$id]
            $min = if ($id -in 'history-reveal','history-top') { 18 } elseif ($id -eq 'history-locate') { 50 } else { 28 }
            if (!$box -or $box[2] -lt $min -or $box[3] -lt 20 -or $box[0]-$box[2]/2 -lt $right-1) { return $false }
            $right = $box[0]+$box[2]/2
            $boxes[$id] = $box
        }
        $signature = $boxes | ConvertTo-Json -Compress
        if ($signature -cne $measure.Last) { $measure.Last=$signature; return $false }
        $report.Sizes.Add([ordered]@{ Width=$Width; Client=$client; Filtered=$Filtered.IsPresent; Header=$boxes })
        return $true
    }
}

function Get-RevealGitCount {
    if (!(Test-Path -LiteralPath $trace)) { return 0 }
    @([RevGroveProbe]::ReadRecords($trace) -match '"event"\s*:\s*"start"').Count
}

function Get-RevealDiffRows {
    $f = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
    @($f.Keys | Where-Object { $_ -match '^diff-cell-\d+$' -and $f[$_][3] -gt 10 } | Sort-Object) -join ','
}

function Test-RevealMove([string] $Label, $Before, [int] $Row, [switch] $Keyboard, [switch] $NoGraph, [int] $HeadWidth=0) {
    Wait-RevealFrame @('history-reveal','rail-history','file-0')
    Wait-CheckoutCondition "settled Diff and Git before $Label" {
        $count = Get-RevealGitCount
        $cells = Get-RevealDiffRows
        [Threading.Thread]::Sleep(250)
        $count -gt 0 -and $cells -and $count -eq (Get-RevealGitCount) -and $cells -ceq (Get-RevealDiffRows)
    }
    $gitBefore = Get-RevealGitCount
    $cellsBefore = Get-RevealDiffRows
    $reads = Get-CheckoutCount 'diff-ready'
    $start = [RevGroveProbe]::ReadRecords($history).Count
    $state = Invoke-RevealAction 'reveal-selection' {
        if ($Keyboard) { $probe.Key(0x7b) } else { Invoke-CheckoutClick 'history-reveal' }
    }
    foreach ($key in 'rows','visible','graph','width','columns','manual_lanes','first','last','next','selected','base',
             'compared','tip','travel','marked','marked_ids','marked_cursor','highlighted','first_parent','current','topo') {
        # The complete event predates the resize. Check the painted graph
        # width at the narrow size instead of the old automatic lane count.
        if ($HeadWidth -and $key -eq 'columns') { continue }
        if (($state[$key] -join ',') -cne ($Before[$key] -join ',')) { throw "$Label changed $key" }
    }
    $cursor = if ($null -ne $state.marked) { $state.marked_cursor } else { $state.selected }
    Test-CheckoutValue $cursor $oids[$Row] "$Label retained the correct complete commit ID"
    $column = if ($NoGraph) { $Before.column } else { 0 }
    if ($state.column -ne $column -or $state.detail_files -ne 1) { throw "Unexpected view after $Label" }
    $proof = @{}
    Wait-CheckoutCondition "expected row position and actual selected node after $Label" {
        $f = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $box = $f["commit-$Row"]
        $rail = $f['rail-history']
        $cell = $f["graph-row-$Row"]
        $node = $f["graph-selected-node-$Row"]
        if (!$rail -or !$box -or $box[3] -lt 22) { return $false }
        if ($Row -eq 0) {
            if (!$cell -or $cell[2] -ne $HeadWidth -or
                [math]::Abs(($box[1]-$box[3]/2)-($rail[1]-$rail[3]/2)) -gt 2) { return $false }
        } elseif ([math]::Abs($box[1]-$rail[1]) -gt $box[3]/2+2) { return $false }
        if ($NoGraph) {
            if ($cell -or $node) { return $false }
        } elseif (!$cell -or !$node -or $node[2] -lt 9 -or $node[3] -lt 9 -or
            [math]::Abs($node[0]-($cell[0]-$cell[2]/2+11)) -gt 1 -or [math]::Abs($node[1]-$box[1]) -gt 1) {
            return $false
        }
        $proof.Row=$box; $proof.Rail=$rail; $proof.Cell=$cell; $proof.Node=$node
        return $true
    }
    [Threading.Thread]::Sleep(220)
    Test-CheckoutValue (Get-RevealGitCount) $gitBefore "$Label started no Git command"
    Test-CheckoutValue (Get-CheckoutCount 'diff-ready') $reads "$Label did not reload Diff"
    Test-CheckoutValue (Get-RevealDiffRows) $cellsBefore "$Label kept the visible Diff rows"
    Test-CheckoutValue ([RevGroveProbe]::ReadRecords($history).Count) ($start+1) "$Label produced only one viewport event"
    $report.Moves.Add([ordered]@{ Label=$Label; Keyboard=$Keyboard.IsPresent; Oid=$cursor; Display=$proof; State=$state; GitStarts=$gitBefore })
}

function Test-RevealBlocked([string] $Reason, [string[]] $Present, [switch] $Mouse, [int] $Key=0x7b) {
    Wait-RevealFrame $Present
    $start = [RevGroveProbe]::ReadRecords($history).Count
    $probe.Key($Key)
    if ($Mouse) { Invoke-CheckoutClick 'history-reveal' }
    [Threading.Thread]::Sleep(250)
    Wait-RevealFrame $Present
    Test-CheckoutValue ([RevGroveProbe]::ReadRecords($history).Count) $start "protected $Reason"
}

function Move-RevealToStart([int] $First=0) {
    $rail = Get-CheckoutRegion 'rail-history'
    $probe.Click($rail[0],[int]($rail[1]-$rail[3]/2+4),$false)
    Wait-RevealFrame @("commit-$First",'history-reveal') @('commit-77','commit-78')
}

function Move-RevealThumbToEnd {
    Wait-RevealFrame @('commit-0','rail-history') @('commit-77')
    $rail = Get-CheckoutRegion 'rail-history'
    $x = $rail[0]
    $start = [int]($rail[1]-$rail[3]/2+5)
    $end = [int]($rail[1]+$rail[3]/2-4)
    $probe.Pointer(0x200,$x,$start,0)
    $probe.Pointer(0x201,$x,$start,1)
    try {
        $probe.Pointer(0x200,$x,$end,1)
        Wait-RevealFrame @('commit-153','rail-history') @('commit-0','commit-77')
        Test-RevealBlocked 'F12 during thumb drag' @('commit-153','rail-history')
    } finally {
        # No intervening mouse move. It would clear GPUI's keyboard modality.
        $probe.Pointer(0x202,$x,$end,0)
    }
}

function Test-RevealDiffThumbRelease([string] $InitialRows) {
    # The previous click centered the Diff thumb. Drag it up across the
    # splitter to the bottom of the history track while history owns F12.
    Wait-RevealFrame @('graph-selected-node-77','rail-history','rail-patch')
    $patch = Get-CheckoutRegion 'rail-patch'
    $rail = Get-CheckoutRegion 'rail-history'
    $x = $rail[0]
    $y = [int]($rail[1]+$rail[3]/2-4)
    $middleRows = Get-RevealDiffRows
    $probe.Pointer(0x200,$patch[0],$patch[1],0)
    $probe.Pointer(0x201,$patch[0],$patch[1],1)
    try {
        $probe.Pointer(0x200,$x,$y,1)
        Wait-CheckoutCondition 'dragging the Diff thumb over history restored the first Diff rows' {
            $rows = Get-RevealDiffRows
            $rows -and $rows -cne $middleRows -and $rows -ceq $InitialRows
        }
        Test-RevealBlocked 'F12 during a Diff drag over history' @('graph-selected-node-77','rail-history')
    } finally {
        $probe.Pointer(0x202,$x,$y,0)
    }
    Test-RevealBlocked 'F12 after releasing the Diff thumb over history' @('graph-selected-node-77','rail-history')

    # A fresh history press at the same point must grant F12. Click()
    # would send a mouse move first and could hide a stale Diff drag.
    $probe.Pointer(0x201,$x,$y,1)
    $probe.Pointer(0x202,$x,$y,0)
    Wait-RevealFrame @('commit-153','rail-history') @('commit-0','commit-77')
    Test-CheckoutValue (Get-RevealDiffRows) $InitialRows 'the history press kept the Diff at the top'
}

function Test-RevealWindow([string] $Mode) {
    . "$PSScriptRoot\checkout-probe.ps1" -Suite history-reveal -RustExe $script:RustExe -TimeoutSeconds $script:TimeoutSeconds
    $history = Join-Path $run 'history.jsonl'
    $trace = Join-Path $run 'git.jsonl'
    $readOnly = $Mode -eq 'ReadOnly'
    $report.Mode = $Mode
    $report.Sizes = [Collections.Generic.List[object]]::new()
    $report.Moves = [Collections.Generic.List[object]]::new()
    try {
        New-RevealFixture
        $before = Get-RevealProof
        $app = New-CheckoutProcess $exe
        $app.Environment['REVGROVE_DATA_DIR'] = "$run\data"
        $app.Environment['REVGROVE_UI_LAYOUT'] = $layout
        $app.Environment['REVGROVE_TIMINGS'] = $events
        $app.Environment['REVGROVE_HISTORY_TRACE'] = $history
        $app.Environment['GIT_TRACE2_EVENT'] = $trace.Replace('\','/')
        $initial = Invoke-RevealAction 'complete' { $probe.Start($app,$repo,$readOnly) }
        Wait-RevealFrame @('history-select','rail-history','commit-0','graph-selected-node-0','graph-right','diff-first-change')
        if ($probe.Title.Contains('只读') -ne $readOnly) { throw 'Unexpected application mode.' }
        $order = if ($initial.topo) { '--topo-order' } else { '--date-order' }
        $oids = (Invoke-CheckoutGit @('rev-list',$order,'HEAD')) -split '\r?\n'
        $hits = (Invoke-CheckoutGit @('rev-list',$order,'--grep=zxqhit','HEAD')) -split '\r?\n'
        if ($oids.Count -ne 154 -or $initial.selected -cne $oids[0] -or $initial.graph -ne 154 -or
            $initial.width -ne 32 -or $hits.Count -ne 60 -or $hits[38] -cne $oids[77]) {
            throw 'History did not match the fixture.'
        }
        foreach ($width in 1320,1190,1080,955,865) { Test-RevealWidth $width }
        # No row click, wheel, graph gesture or header button has granted
        # keyboard ownership. The track press alone must enable F12.
        Wait-RevealFrame @('commit-0','graph-row-0','graph-selected-node-0') @('text-input-ready')
        $headWidth = (Get-CheckoutRegion 'graph-row-0')[2]
        Invoke-CheckoutClick 'rail-history'
        Wait-RevealFrame @('commit-77','commit-78') @('commit-0')
        Test-RevealBlocked 'PageDown after the initial rail press' @('commit-77','commit-78') -Key 0x22
        Test-RevealMove 'initial HEAD after a track click' $initial 0 -Keyboard -HeadWidth $headWidth
        # Establish a nonempty forward stack before moving away on both axes.
        Invoke-CheckoutClick 'rail-history'
        Wait-RevealFrame @('commit-77','commit-78') @('commit-0')
        foreach ($row in 77,78) {
            $visit = Invoke-RevealAction 'visit' { Invoke-CheckoutStep "commit-$row" 'diff-ready' }
            Test-CheckoutValue $visit.selected $oids[$row] "visit displayed row $row"
        }
        $back = Invoke-RevealAction 'recalled' { Invoke-CheckoutStep 'history-back' 'diff-ready' }
        if ($back.selected -cne $oids[77] -or $back.travel[1] -lt 1) { throw 'Failed to create a forward visit.' }
        Wait-RevealFrame @('graph-selected-node-77','graph-right')
        $pan = Invoke-RevealAction 'pan' { Invoke-CheckoutClick 'graph-right' }
        if ($pan.column -le 0) { throw 'The node did not move off screen.' }
        Wait-RevealFrame @('graph-row-77') @('graph-selected-node-77')
        $top = Invoke-RevealAction 'scroll-top' { Invoke-CheckoutClick 'history-top' }
        Wait-RevealFrame @('commit-0') @('commit-77')
        Test-RevealMove 'F12 after horizontal pan and top' $top 77 -Keyboard
        $forward = Invoke-RevealAction 'recalled' { Invoke-CheckoutStep 'history-forward' 'diff-ready' }
        Test-CheckoutValue $forward.selected $oids[78] 'forward history still visits the same object'
        $back = Invoke-RevealAction 'recalled' { Invoke-CheckoutStep 'history-back' 'diff-ready' }
        Wait-RevealFrame @('graph-selected-node-77')
        $box = Get-CheckoutRegion 'commit-77'
        $null = $probe.WheelAt($box[0],$box[1],16)
        Wait-RevealFrame @('rail-history','history-reveal') @('commit-77')
        Test-RevealMove 'F12 after scrolling the list' $back 77 -Keyboard
        Wait-RevealFrame @('graph-selected-node-77','graph-right','graph-resize')
        $pan = Invoke-RevealAction 'pan' { Invoke-CheckoutClick 'graph-right' }
        $changed = Invoke-RevealAction 'graph-width' {
            $grip = Get-CheckoutRegion 'graph-resize'
            $probe.Pointer(0x200,$grip[0],$grip[1],0)
            $probe.Pointer(0x201,$grip[0],$grip[1],1)
            $probe.Pointer(0x200,($grip[0]-42),$grip[1],1)
            $probe.Pointer(0x202,($grip[0]-42),$grip[1],0)
        }
        if ($changed.manual_lanes -ne $pan.columns-3 -or $changed.column -le 0) { throw 'Graph width drag was not applied.' }
        Wait-RevealFrame @('graph-row-77') @('graph-selected-node-77')
        Move-RevealToStart
        Test-RevealMove 'mouse after graph resize and manual vertical scroll' $changed 77
        Invoke-CheckoutClick 'history-columns'
        Invoke-CheckoutClick '图'
        Invoke-CheckoutClick 'history-options-close'
        $top = Invoke-RevealAction 'scroll-top' { Invoke-CheckoutClick 'history-top' }
        Wait-RevealFrame @('commit-0') @('commit-77','graph-row-0')
        Test-RevealMove 'hidden graph' $top 77 -NoGraph
        Invoke-CheckoutClick 'history-columns'
        Invoke-CheckoutClick '图'
        Invoke-CheckoutClick 'history-options-close'
        Wait-RevealFrame @('graph-selected-node-77','history-reveal')

        # The list and Diff share a root focus handle. Neither the Diff nor
        # a transient menu can authorize a list hotkey.
        Move-RevealToStart
        $cell = ((Get-RevealDiffRows) -split ',')[0]
        Invoke-CheckoutClick $cell
        Test-RevealBlocked 'Diff body' @('commit-0',$cell)
        $originalDiff = Get-RevealDiffRows
        Invoke-CheckoutClick 'rail-patch'
        Wait-CheckoutCondition 'Diff scrollbar moved only the Diff' {
            $rows = Get-RevealDiffRows
            $rows -and $rows -cne $originalDiff
        }
        Test-RevealBlocked 'Diff scrollbar' @('commit-0','rail-patch')
        Move-RevealThumbToEnd
        Test-RevealBlocked 'PageUp after a thumb drag' @('commit-153','rail-history') -Key 0x21
        Test-RevealMove 'F12 after reading Diff and dragging the history thumb' $top 77 -Keyboard
        Test-RevealDiffThumbRelease $originalDiff
        Test-RevealMove 'F12 after pressing history where the Diff thumb was released' $top 77 -Keyboard
        Move-RevealToStart
        Invoke-CheckoutClick 'history-columns'
        Test-RevealBlocked 'columns menu' @('commit-0','history-options-close')
        Invoke-CheckoutClick 'history-options-close'
        Invoke-CheckoutClick 'history-reveal'
        Wait-RevealFrame @('graph-selected-node-77','commit-78')

        $null = Invoke-RevealAction 'marked' { Invoke-CheckoutClick 'history-select' }
        $marks = Invoke-RevealAction 'marked' { Invoke-CheckoutClick 'commit-78' }
        if (($marks.marked_ids -join ',') -cne ($oids[77,78] -join ',') -or $marks.selected -cne $oids[77]) {
            throw 'Unexpected marked rows.'
        }
        $controls = @('history-mark-count-2','history-mark-copy','history-mark-compare','history-mark-done')
        $writes = @('history-mark-mail','history-mark-replay')
        if ($readOnly) { Wait-RevealFrame $controls $writes } else { Wait-RevealFrame ($controls+$writes) }
        Invoke-CheckoutClick ((Get-RevealDiffRows) -split ',')[0]
        Move-RevealToStart
        Test-RevealBlocked 'End after a rail press in multi-selection' @('commit-0','history-mark-count-2') -Key 0x23
        Test-RevealMove 'marked cursor' $marks 78 -Keyboard
        $removed = Invoke-RevealAction 'marked' { Invoke-CheckoutClick 'commit-78' }
        if ($removed.marked -ne 1 -or $removed.marked_cursor -cne $oids[78]) { throw 'The cursor should now be unmarked.' }
        Move-RevealToStart
        Test-RevealBlocked 'unmarked cursor' @('commit-0','history-mark-count-1') -Mouse
        Invoke-CheckoutClick 'history-mark-done'
        Invoke-CheckoutClick 'history-reveal'
        Wait-RevealFrame @('graph-selected-node-77','commit-78')
        $null = Invoke-RevealAction 'marked' { Invoke-CheckoutClick 'history-select' }
        $marks = Invoke-RevealAction 'marked' { Invoke-CheckoutClick 'commit-78' }
        Move-RevealToStart
        Test-RevealMove 'click the selection count' $marks 78
        $pair = Invoke-RevealAction 'marked-compare' { Invoke-CheckoutStep 'history-mark-compare' 'diff-ready' }
        if (($pair.compared -join ',') -cne ($oids[78,77] -join ',')) { throw 'Incorrect comparison direction.' }
        $top = Invoke-RevealAction 'scroll-top' { Invoke-CheckoutClick 'history-top' }
        Wait-RevealFrame @('commit-0') @('commit-77')
        Test-RevealMove 'comparison B' $top 77

        # Deliberately return to single-selection before narrowing the query.
        $null = Invoke-RevealAction 'visit' { Invoke-CheckoutStep 'commit-77' 'diff-ready' }
        Invoke-CheckoutClick 'history-search-mode'
        Invoke-CheckoutClick '已加载'
        $filtered = Invoke-RevealAction 'filtered' { Send-SgHistoryQuery $probe $layout $TimeoutSeconds 'zxqhit' }
        if ($filtered.visible -ne $hits.Count -or $filtered.first -cne $hits[0] -or $filtered.last -cne $hits[-1] -or
            $filtered.selected -cne $oids[77]) { throw 'Unexpected quick-filter result.' }
        Wait-RevealFrame @('commit-1','history-clear','history-locate') @('commit-77','graph-row-1') 'history-search'
        Test-RevealBlocked 'search input' @('text-input-ready','history-clear','commit-1')
        $rail = Get-CheckoutRegion 'rail-history'
        $probe.Click($rail[0],[int]($rail[1]+$rail[3]/2-4),$false)
        Wait-RevealFrame @('commit-119','history-search') @('commit-1','commit-77') 'history-search'
        Test-RevealBlocked 'rail press while editing search' @('text-input-ready','history-clear','commit-119')
        Move-RevealToStart -First 1
        foreach ($width in 865,955,1080,1190,1320) { Test-RevealWidth $width -Filtered }
        Test-RevealMove 'sparse position 38, original index 77' $filtered 77 -NoGraph
        Invoke-CheckoutClick ((Get-RevealDiffRows) -split ',')[0]
        Move-RevealToStart -First 1
        Test-RevealMove 'F12 from the filtered history rail' $filtered 77 -Keyboard -NoGraph
        $first = Invoke-RevealAction 'filtered' { Invoke-CheckoutClick 'first-parent' }
        if (!$first.first_parent -or $first.visible -ne $hits.Count -or $first.rows -ne 123) { throw 'Unexpected first-parent result.' }
        Wait-RevealFrame @('history-clear','history-locate','commit-1') @('commit-77','graph-row-1')
        Test-RevealMove 'filtered first-parent history' $first 77 -NoGraph
        Invoke-CheckoutClick 'history-search'
        Wait-RevealFrame @('history-search','history-clear') @() 'history-search'
        $empty = Invoke-RevealAction 'filtered' { $probe.Text('qnomatchxyz') }
        if ($empty.visible -or $empty.selected) { throw 'An empty result should have no selection.' }
        Wait-RevealFrame @('history-clear') @('history-reveal','commit-77','history-select')
        Test-RevealBlocked 'empty history' @('history-clear')
        Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no write action'
        $report.ExitCode = Close-CheckoutPhase $Mode
        Test-CheckoutValue ((Get-RevealProof) -ceq $before) $true 'unchanged HEAD, refs, reflogs, index, configuration and files'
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
    if ($Case -eq 'All' -or $Case -eq $mode) { Test-RevealWindow $mode }
}
