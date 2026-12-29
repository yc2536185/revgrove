#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds=50,
    [switch] $FixtureOnly,
    [switch] $Narrow
)

# A read-only window and a new, isolated fixture. FixtureOnly runs just the
# ordinary Git vs paged Git comparison. It never loads the desktop probe.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Windows is required.' }
$project=Split-Path -Parent $PSScriptRoot
$tools=if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $project '.toolchain' }
$git=Join-Path $tools 'git\cmd\git.exe'
$dir=Join-Path $project ('.local\comparison-pages-smoke\'+[guid]::NewGuid().ToString('N'))
$repo=Join-Path $dir '分页 fixture'
$homeDir=Join-Path $dir 'home'
$profileDir=Join-Path $dir 'data'
$template=Join-Path $dir 'empty'
$layout=Join-Path $dir 'layout.json'
$history=Join-Path $dir 'history.jsonl'
$state=Join-Path $dir 'pages.jsonl'
$trace=Join-Path $dir 'git.jsonl'
$timing=Join-Path $dir 'events.tsv'
$null=New-Item -ItemType Directory -Path $dir,$repo,$homeDir,$profileDir,$template
Write-Host "Artifacts $dir"
$cursor=@{}
$probe=$null
$report=[ordered]@{
    Passed=$false
    FixtureOnly=$FixtureOnly.IsPresent
    Pages=[Collections.Generic.List[object]]::new()
    Controls=[Collections.Generic.List[string]]::new()
    Located=[Collections.Generic.List[string]]::new()
    Comparisons=[Collections.Generic.List[object]]::new()
    Transitions=[Collections.Generic.List[object]]::new()
}

function New-PageProcess([string]$Program) {
    $info=[Diagnostics.ProcessStartInfo]::new($Program)
    $info.CreateNoWindow=$true
    $info.UseShellExecute=$false
    $info.WorkingDirectory=$repo
    $vars=$info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|REVGROVE_|SG_|SOURCEGIT_|XDG_|EMAIL$)') {$null=$vars.Remove($key)}
    }
    $vars['HOME']=$vars['USERPROFILE']=$vars['TEMP']=$vars['TMP']=$homeDir
    $vars['PATH']="$(Split-Path $git);$env:SystemRoot\System32;$env:SystemRoot"
    $vars['GIT_CEILING_DIRECTORIES']=$dir
    $vars['GIT_CONFIG_NOSYSTEM']=$vars['GIT_ATTR_NOSYSTEM']='1'
    $vars['GIT_CONFIG_GLOBAL']='NUL'
    $vars['GIT_TEMPLATE_DIR']=$template
    $vars['GIT_ALLOW_PROTOCOL']='file'
    $vars['GIT_OPTIONAL_LOCKS']=$vars['GIT_TERMINAL_PROMPT']='0'
    return $info
}

function Invoke-PageGit([string[]]$Arguments) {
    $info=New-PageProcess $git
    $info.RedirectStandardOutput=$true
    $info.StandardOutputEncoding=[Text.UTF8Encoding]::new($false)
    foreach ($arg in $Arguments) {$info.ArgumentList.Add($arg)}
    $child=[Diagnostics.Process]::Start($info)
    try {
        $output=$child.StandardOutput.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode) {throw "Git fixture failed ($($child.ExitCode))"}
        return $output.GetAwaiter().GetResult().TrimEnd()
    } finally {$child.Dispose()}
}

function New-PageHistory {
    $author='committer Fixture <fixture@example.invalid> 1700000000 +0000'
    $lf=[char]10
    $writer=[Text.StringBuilder]::new()
    function Add-PageCommit([string]$branch,[int]$mark,[string]$message,[int]$parent,[string]$name,[string]$body) {
        $null=$writer.Append("commit refs/heads/$branch$lf"+"mark :$mark$lf$author$lf"+"data $($message.Length)$lf$message$lf")
        if ($parent) { $null=$writer.Append("from :$parent$lf") }
        $null=$writer.Append("M 100644 inline $name$lf"+"data $($body.Length)$lf$body$lf$lf")
    }
    Add-PageCommit 'trunk' 1 'foundation' 0 'seed.txt' 'base'
    $mark=1
    foreach($branch in 'left','right') {
        $last=1
        $count=if ($branch -eq 'left') {1025} else {513}
        for ($i=1; $i -le $count; $i++) {
            if ($i -eq 3) {
                $mark++
                Add-PageCommit $branch $mark "equivalent-$branch" $last 'both.txt' 'same'
                $last=$mark
            }
            $mark++
            Add-PageCommit $branch $mark 'same title' $last "$branch.txt" "$branch-$i"
            $last=$mark
        }
    }
    $null=$writer.Append("commit refs/heads/right$lf$author$lf"+"data 5$lf"+"merge$lf"+"from :$last$lf"+"merge :1$lf$lf"+"done$lf")
    $info=New-PageProcess $git
    $info.RedirectStandardInput=$true
    foreach ($arg in 'fast-import','--quiet','--done') { $info.ArgumentList.Add($arg) }
    $child=[Diagnostics.Process]::Start($info)
    try {
        $bytes=[Text.Encoding]::ASCII.GetBytes($writer.ToString())
        $child.StandardInput.BaseStream.Write($bytes,0,$bytes.Length)
        $child.StandardInput.Close()
        $child.WaitForExit()
        if ($child.ExitCode) {throw 'fast-import failed'}
    } finally { $child.Dispose() }
}

function Get-PageSnapshot {
    return [ordered]@{
        HEAD=Invoke-PageGit @('rev-parse','HEAD')
        Refs=Invoke-PageGit @('show-ref')
        Index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        Log=Invoke-PageGit @('reflog','show','--format=%H','HEAD')
        Status=Invoke-PageGit @('status','--porcelain')
    } | ConvertTo-Json -Compress
}

function Get-PageReference([string]$Other,[string]$Tip,[int]$Count) {
    $walk=@('log','--topo-order','--cherry-pick','--right-only','--no-merges','--format=%H')
    $full=(Invoke-PageGit ($walk+@("$Other...$Tip",'--'))) -split '\r?\n'
    if ($full.Count -ne $Count -or @($full|Sort-Object -Unique).Count -ne $Count) {throw 'Wrong reference list'}
    $joined=@()
    for ($n=0; $n -lt $Count; $n+=512) {
        $page=(Invoke-PageGit ($walk+@("--skip=$n",'--max-count=513',"$Other...$Tip",'--'))) -split '\r?\n'
        if ($page.Count -ne [math]::Min(513,$Count-$n) -or $page[0] -cne $full[$n] -or
            ($page.Count -eq 513 -and $page[512] -cne $full[$n+512])) {throw 'Incorrect Git seam'}
        $joined+=@($page|Select-Object -First 512)
    }
    if (($full -join ',') -cne ($joined -join ',')) {throw 'Git pages did not reconstruct the complete filtered walk'}
    return $full
}

function Wait-PageFrame([string[]]$Present,[string[]]$Absent=@()) {
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $Present -Absent $Absent
}
function Get-PageGeometry([Collections.IDictionary]$Frame,[string[]]$Present,[string[]]$Absent) {
    foreach ($key in $Absent) {if ($Frame.Contains($key)) {return $null}}
    $rects=[ordered]@{}
    foreach ($key in $Present) {
        $box=$Frame[$key]
        if (!$box -or $box.Count -ne 4 -or $box[2] -le 4 -or $box[3] -le 4) {return $null}
        $rects[$key]=$box
    }
    return $rects
}

function Invoke-PageButton([string]$Id,[switch]$Immediate,[string[]]$With=@(),[string[]]$Without=@()) {
    if ($With.Count -or $Without.Count) {
        # Underlying buttons can still be painted behind a modal. Read all
        # markers and the click position from the same unobstructed layout.
        $required=@($Id)+$With
        $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
        $previous=''
        do {
            $probe.Observe()
            $rects=$null
            try {$rects=Get-PageGeometry (Read-PagerLayout) $required $Without}
            catch [IO.IOException] {}
            if ($rects) {
                $signature=$rects|ConvertTo-Json -Compress
                if ($signature -ceq $previous) {break}
                $previous=$signature
            } else {$previous=''}
            if ($probe.Clock.Elapsed.TotalSeconds -ge $deadline) {throw "No current unobstructed $Id in $layout"}
            [Threading.Thread]::Sleep(60)
        } while ($true)
        $box=$rects[$Id]
        $report.Transitions.Add([ordered]@{Control=$Id;Geometry=$rects;AtMs=$probe.Clock.Elapsed.TotalMilliseconds})
    } else {
        Wait-PageFrame @($Id)
        $box=(Read-PagerLayout)[$Id]
    }
    $probe.Click($box[0],$box[1],$false)
    $report.Controls.Add($Id)
    if (!$Immediate) {[Threading.Thread]::Sleep(120)}
}
function Read-PagerLayout {
    return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
}

function Get-ComparisonMark {
    return @{Trace=[RevGroveProbe]::ReadRecords($trace).Count;Timing=[RevGroveProbe]::ReadRecords($timing).Count}
}

function Assert-ComparisonCommands($Calls,[string]$Left,[string]$Right) {
    if ($Calls.Count -ne 2 -or $Calls[0].argv -cnotcontains '--name-status' -or
        $Calls[0].argv[-3] -cne $Left -or $Calls[0].argv[-2] -cne $Right -or $Calls[0].argv[-1] -cne '--' -or
        $Calls[1].argv -cnotcontains '--patch' -or $Calls[1].argv[-4] -cne $Left -or
        $Calls[1].argv[-3] -cne $Right -or $Calls[1].argv[-2] -cne '--') {
        throw "Expected one file list and one patch for $Left -> $Right. See $trace"
    }
}

function Wait-PageComparison($Mark,[string]$Left,[string]$Right,[switch]$Draft) {
    # Swapping A and B can leave every control at the same coordinates.
    # Require fresh Git reads and a layout for this particular direction.
    $fromBase=$Left -ceq $baseId
    $with=@('viewer-bases','viewer-candidates','swap','leave-compare','file-0','history-clear')
    $without=@('close-hub','hub-row-1','ref-compare','base-close','base-apply','candidates-close','history-options-close','details')
    if ($fromBase) {$with+='viewer-direct'} else {$without+='viewer-direct'}
    if ($Draft) {
        $with+='history-regex-run'
        $without+='commit-0','history-regex-retry'
    } else {
        $with+='commit-0'
        $without+='commit-1','graph-row-0','history-regex-run'
    }
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $events=([RevGroveProbe]::ReadRecords($timing) | Select-Object -Skip $Mark.Timing) -join [Environment]::NewLine
        if ($events -match '\terror ') {throw "Comparison read failed. See $timing"}
        if ($events -match '(?s)\tdiff-ready.*\tdiff-layout rows=[1-9]') {
            $view=Read-PagerLayout
            if ((Get-PageGeometry $view $with $without) -and @($view.Keys -match '^diff-cell-\d+$').Count) {
                $calls=@([RevGroveProbe]::ReadRecords($trace) | Select-Object -Skip $Mark.Trace | Where-Object {
                    $_.Contains('"event":"start"') -and $_.Contains('"diff"')
                } | ForEach-Object {$_|ConvertFrom-Json} | Where-Object {$_.argv -ccontains 'diff'})
                Assert-ComparisonCommands $calls $Left $Right
                $report.Comparisons.Add([ordered]@{Left=$Left;Right=$Right;Draft=$Draft.IsPresent;File=$calls[1].argv[-1]})
                return
            }
        }
        if ($probe.Clock.Elapsed.TotalSeconds -ge $deadline) {throw "Missing current comparison $Left -> $Right in $layout"}
        [Threading.Thread]::Sleep(65)
    } while ($true)
}

function Open-PageBases([switch]$Draft) {
    # The fixture's checked-out "left" has a worktree details button.
    # Selecting "right" removes it and installs a different guarded card.
    Invoke-PageButton 'manage-branches' -With 'history-clear' -Without 'candidates-close','history-options-close','close-hub'
    Invoke-PageButton 'hub-row-1' -With 'hub-row-0','close-hub','ref-tree-details','ref-compare'
    $mark=Get-ComparisonMark
    Invoke-PageButton 'ref-compare' -With 'hub-row-1','close-hub','ref-jump' -Without 'ref-tree-details','open-occupied'
    Wait-PageComparison $mark $a $b -Draft:$Draft
    Invoke-PageButton 'viewer-bases' -With 'viewer-candidates','leave-compare' -Without 'close-hub','ref-compare','base-close','viewer-direct'
}

function Open-PageCandidates([switch]$Direct) {
    $with=@('viewer-bases','swap','leave-compare','file-0')
    $without=@('candidates-close','close-hub','base-close','base-apply','history-options-close','details')
    if ($Direct) {$without+='viewer-direct'} else {$with+='viewer-direct'}
    Invoke-PageButton 'viewer-candidates' -With $with -Without $without
    Wait-PageFrame @('candidates-close') @('base-close','close-hub')
}

function Assert-PagerGeometry($Initial,$Painted) {
    $rightEdge=0
    foreach ($key in 'candidate-a-prev','candidate-a-next','candidate-b-prev','candidate-b-next') {
        $old=$Initial[$key]
        $new=$Painted[$key]
        if (!$old -or !$new -or $new[2] -lt 60 -or $new[3] -lt 20) {throw "Missing or clipped $key"}
        if ($new[0]-$new[2]/2 -lt $rightEdge-1) {throw "Overlapping pager controls at $key"}
        $rightEdge=$new[0]+$new[2]/2
        foreach ($n in 0..3) {
            if ([math]::Abs($old[$n]-$new[$n]) -gt 1) {throw "Page button moved $key"}
        }
    }
    if ($Painted.Contains('candidate-a-cancel')) {
        $cancel=$Painted['candidate-a-cancel']
        $prev=$Painted['candidate-a-prev']
        $next=$Painted['candidate-a-next']
        if ($cancel[2] -lt 74 -or $cancel[3] -lt 20 -or [math]::Abs($cancel[1]-$prev[1]) -gt 1 -or
            $cancel[0]-$cancel[2]/2 -le $prev[0]+$prev[2]/2 -or
            $cancel[0]+$cancel[2]/2 -ge $next[0]-$next[2]/2 -or
            !$Painted.Contains('candidate-a-prev-disabled') -or !$Painted.Contains('candidate-a-next-disabled') -or
            $Painted.Contains('candidate-b-prev-disabled') -or !$Painted.Contains('candidate-b-next-disabled') -or
            $Painted.Contains('candidate-b-cancel')) {throw 'Cancel collided with the pager or disabled the other column'}
    }
}

function Test-PageDoubleClick($Initial) {
    $box=$Initial['candidate-a-next']
    $start=[RevGroveProbe]::ReadRecords($trace).Count
    foreach ($press in 1,2) {
        $probe.Click($box[0],$box[1],$false)
        $report.Controls.Add('candidate-a-next')
    }
    Assert-PageColumns 'candidate-page' 512 0 0 512 0
    Wait-PageFrame @('candidate-a-512','candidate-b-0','candidate-a-prev','candidate-a-next') @('candidate-a-0','candidate-a-prev-disabled','candidate-a-next-disabled','candidate-a-cancel')
    Assert-PagerGeometry $Initial (Read-PagerLayout)
    $reads=@([RevGroveProbe]::ReadRecords($trace)|Select-Object -Skip $start|Where-Object {
        $_.Contains('"event":"start"') -and $_.Contains('--cherry-pick')
    }|ForEach-Object {$_|ConvertFrom-Json})
    if ($reads.Count -ne 1 -or $reads[0].argv -notcontains '--skip=512' -or
        $reads[0].argv -cnotcontains "$b...$a") {throw 'A double click did not issue exactly one A page request'}
    $report.DoubleClickReadCount=$reads.Count
}

function Test-SingleColumnCancel($Initial) {
    # Start with both columns on page two. Ask A to move back, then use
    # its actual pending control. Never retry a click or delay Git.
    $ready=Read-PagerLayout
    Assert-PagerGeometry $Initial $ready
    $start=$cursor[$state]
    $box=$ready['candidate-a-prev']
    $probe.Click($box[0],$box[1],$false)
    $report.Controls.Add('candidate-a-prev')
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $attempted=$false
    $completed=$false
    do {
        $probe.Observe()
        $frame=Read-PagerLayout
        $cancel=$frame['candidate-a-cancel']
        if (!$cancel -and $frame.Contains('candidate-a-prev-disabled') -and $frame.Contains('candidate-a-next-disabled')) {
            throw 'A pending page disabled both directions without offering cancellation'
        }
        # If the model already published the page, an older painted frame
        # cannot authorize a cancellation. Disclose that case separately.
        if ([RevGroveProbe]::ReadRecords($state).Count -gt $start) {
            $completed=$true
            if ($cancel) {Assert-PagerGeometry $Initial $frame}
            break
        }
        if ($cancel) {
            $probe.Click($cancel[0],$cancel[1],$false)
            $report.Controls.Add('candidate-a-cancel')
            $attempted=$true
            Assert-PagerGeometry $Initial $frame
            $report.PendingButtons=@{
                Previous=$frame['candidate-a-prev']
                Cancel=$cancel
                Next=$frame['candidate-a-next']
            }
            break
        }
        [Threading.Thread]::Sleep(5)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline)
    if ($attempted) {
        # No fallback after an actual cancel click. Only the cancelled
        # transition and the unchanged two pages can pass these checks.
        Assert-PageColumns 'candidate-cancel' 512 512 0 512 512
        Wait-PageFrame @('candidate-a-512','candidate-b-512','candidate-b-next-disabled') @('candidate-a-cancel','candidate-a-prev-disabled','candidate-a-next-disabled','candidate-b-prev-disabled')
        $report.SingleColumnCancel='verified'
    } elseif ($completed) {
        # A very fast machine can complete before the first pending paint.
        # Verify that exact response, then return to page two by keyboard.
        Assert-PageColumns 'candidate-page' 0 512 0 511 512
        Wait-PageFrame @('candidate-a-511','candidate-b-512','candidate-a-prev-disabled') @('candidate-a-512','candidate-a-cancel')
        $probe.Key(0x22)
        Assert-PageColumns 'candidate-page' 512 512 0 512 512
        Wait-PageFrame @('candidate-a-512','candidate-b-512') @('candidate-a-prev-disabled','candidate-a-next-disabled','candidate-a-cancel')
        $report.SingleColumnCancel='not-observed-completed-before-click'
        Write-Warning 'No pending frame before completion. Verify cancellation separately with the cancelling_one_column_preserves_both_pages_and_cannot_advance_on_a_double_click model test.'
    } else {
        throw 'No cancellation control or completed page before the deadline'
    }
    $after=Read-PagerLayout
    Assert-PagerGeometry $Initial $after
    if (($after['candidate-b-512'] -join ',') -cne ($ready['candidate-b-512'] -join ',')) {
        throw 'A page request moved the B column'
    }
    $probe.Key(0x27)
}

function Wait-PageRecord([string]$Event,[string]$File=$state) {
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    if (!$cursor.ContainsKey($File)) {$cursor[$File]=0}
    do {
        $probe.Observe()
        if (Test-Path -LiteralPath $File) {
            $rows=[RevGroveProbe]::ReadRecords($File)
            while ($cursor[$File] -lt $rows.Count) {
                $line=$rows[$cursor[$File]]
                $cursor[$File]++
                $record=$line|ConvertFrom-Json -AsHashtable
                if ($record['failed']) {throw "Query failed in $File"}
                if ($record.event -eq $Event) {return $record}
                if ($Event -in 'candidate-page','candidate-cancel' -and $record.event -in 'candidate-page','candidate-cancel') {
                    throw "Unexpected $($record.event) while awaiting $Event"
                }
            }
        }
        [Threading.Thread]::Sleep(60)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No $Event in $File"
}

function Assert-PageColumns([string]$Event,[int]$OffsetA,[int]$OffsetB,[int]$Active,[int]$PickA,[int]$PickB,[switch]$Reversed) {
    $record=Wait-PageRecord $Event
    $pair=if ($Reversed) {@($b,$a)} else {@($a,$b)}
    if (($record.pair -join ',') -cne ($pair -join ',') -or $record.active -ne $Active -or $record.sides.Count -ne 2) {
        throw 'Lost the ordered pair or active column'
    }
    foreach ($side in 0,1) {
        $page=$record.sides[$side]
        $ids=$reference[$pair[$side]]
        $offset=@($OffsetA,$OffsetB)[$side]
        $pick=@($PickA,$PickB)[$side]
        $end=[math]::Min($offset+511,$ids.Count-1)
        $next=if ($end+1 -lt $ids.Count) {$ids[$end+1]} else {$null}
        if ($page.offset -ne $offset -or $page.total -ne $rawTotals[$pair[$side]] -or
            $page.truncated -ne [bool]$next -or $page.next -cne $next -or $page.pending -or
            ($page.ids -join ',') -cne ($ids[$offset..$end] -join ',') -or $page.selected -cne $ids[$pick]) {
            throw "Wrong contents, seam or selection for column $side at offset $offset"
        }
    }
    $report.Pages.Add(@{Event=$Event;Pair=$pair;Offsets=@($OffsetA,$OffsetB);Active=$Active;Picked=@($PickA,$PickB)})
    Write-Host "$Event A=$OffsetA B=$OffsetB active=$Active"
}

function Test-PageJump([string]$Oid,[string]$Button,[switch]$PendingExpression) {
    $start=[RevGroveProbe]::ReadRecords($trace).Count
    $ticks=[RevGroveProbe]::ReadRecords($timing).Count
    if ($Button) {Invoke-PageButton $Button} else {$probe.Key(0x0d)}
    $hit=Wait-PageRecord 'complete' $history
    if ($hit.selected -cne $Oid -or $hit.compared -or $hit.base -or $hit.visible -lt 1025) {throw 'Failed to locate a hidden candidate'}
    Wait-PageFrame @('history-back','details') @('viewer-candidates','candidates-close')
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $calls=@([RevGroveProbe]::ReadRecords($trace)|Select-Object -Skip $start|Where-Object {
            $_.Contains('"event":"start"') -and $_.Contains($Oid)
        }|ForEach-Object {$_|ConvertFrom-Json}|Where-Object {$_.argv -ccontains 'diff-tree' -and $_.argv -ccontains $Oid})
        $events=([RevGroveProbe]::ReadRecords($timing)|Select-Object -Skip $ticks) -join "`n"
        $painted=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        if ($calls.Count -ge 2 -and $calls.argv -contains '--name-status' -and $calls.argv -contains '--patch' -and
            $events -match '(?s)\tdiff-ready.*\tdiff-layout rows=[1-9]' -and @($painted.Keys -match '^diff-cell-\d+$').Count) {break}
        if ($probe.Clock.Elapsed.TotalSeconds -ge $until) {throw 'No fresh single-commit patch for the requested object'}
        [Threading.Thread]::Sleep(70)
    } while ($true)
    $mark=Get-ComparisonMark
    Invoke-PageButton 'history-back' -With 'details','file-0' -Without 'viewer-candidates','candidates-close','base-close'
    $back=Wait-PageRecord 'recalled' $history
    if ($PendingExpression) {
        if (($back.compared -join ',') -cne "$baseId,$a" -or !$back.ancestor_mode -or $back.rows -or
            $back.visible -or $back.selected -or $back.base) {throw 'Back lost the independent comparison or ran a draft'}
        Wait-PageFrame @('viewer-candidates','viewer-direct','history-regex-run','history-clear') @('commit-0','history-regex-retry')
    } elseif (($back.compared -join ',') -cne "$baseId,$b" -or !$back.ancestor_mode -or $back.visible -ne 1 -or
        $back.first -cne $baseId -or $back.selected -or $back.base -cne $baseId) {throw 'Back lost the filtered base comparison'}
    Wait-PageFrame @('viewer-candidates','viewer-direct','history-clear')
    Wait-PageComparison $mark $baseId $back.compared[1] -Draft:$PendingExpression
    $report.Located.Add($Oid)
    Open-PageCandidates
}

function Test-PendingExpressionComparison {
    # Reinterpret the previous full ID as an unsubmitted expression. Compare
    # the references independently while no graph row is available.
    Invoke-PageButton 'history-search-mode' -With 'viewer-bases','history-clear' -Without 'candidates-close','close-hub','base-close'
    Invoke-PageButton '改动行正则'
    Wait-PageFrame @('history-regex-run','history-clear') @('viewer-candidates','commit-0')
    Open-PageBases -Draft
    $bases=Wait-PageRecord 'ready'
    if ($bases.a -cne $a -or $bases.b -cne $b -or $bases.chosen -cne $baseId) {throw 'Wrong pending comparison'}
    Invoke-PageButton 'base-swap' -With 'base-close','base-apply','base-choice-0'
    $swap=Wait-PageRecord 'swap'
    if ($swap.a -cne $b -or $swap.b -cne $a) {throw 'Failed to reverse the pending pair'}
    $mark=Get-ComparisonMark
    Invoke-PageButton 'base-apply' -With 'base-close','base-choice-0','base-swap'
    $based=Wait-PageRecord 'base-compare' $history
    if (!$based.ancestor_mode -or ($based.compared -join ',') -cne "$baseId,$a" -or $based.visible) {
        throw 'Wrong base while editing a regular expression'
    }
    Wait-PageComparison $mark $baseId $a -Draft
    Open-PageCandidates
    Assert-PageColumns 'candidates' 0 0 0 0 0 -Reversed
    Invoke-PageButton 'candidate-a-next'
    Assert-PageColumns 'candidate-page' 512 0 0 512 0 -Reversed
    Wait-PageFrame @('candidate-a-512','candidate-b-0')
    Test-PageJump $reference[$b][512] 'candidate-a-512' -PendingExpression
    Assert-PageColumns 'candidates' 512 0 0 512 0 -Reversed
    Wait-PageFrame @('candidate-a-512','candidate-b-0')
    Invoke-PageButton 'candidates-close'
    Wait-PageFrame @('history-regex-run','viewer-direct') @('candidates-close')
    $mark=Get-ComparisonMark
    $probe.Key(0x74)
    $resume=Wait-PageRecord 'comparison-resumed' $history
    if (($resume.compared -join ',') -cne "$baseId,$a" -or !$resume.ancestor_mode -or $resume.rows) {
        throw 'Refresh lost the pending expression or its independent comparison'
    }
    Wait-PageFrame @('history-regex-run','history-clear','viewer-direct','viewer-candidates') @('commit-0')
    Wait-PageComparison $mark $baseId $a -Draft
    $report.PendingComparison=$true
}

function Test-PageWindow {
    if (!('RevGroveProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs') }
    . "$PSScriptRoot\history-probe.ps1"
    $exe=Join-Path $dir 'revgrove.exe'
    Copy-Item -LiteralPath $RustExe -Destination $exe
    $report.SHA256=(Get-FileHash -LiteralPath $exe).Hash
    $info=New-PageProcess $exe
    $info.Environment['REVGROVE_DATA_DIR']=$profileDir
    $info.Environment['REVGROVE_TIMINGS']=$timing
    $info.Environment['REVGROVE_HISTORY_TRACE']=$history
    $info.Environment['REVGROVE_BASE_TRACE']=$state
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
    $script:probe=[RevGroveProbe]::new()
    $probe.Start($info,$repo,$true)
    $null=Wait-PageRecord 'complete' $history
    if ($Narrow) {
        Wait-PageFrame @('preferences','history-search-mode')
        $probe.Resize(930,760)
        $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
        do {
            $probe.Observe()
            $client=$probe.ClientSizeDips()
            $edge=(Read-PagerLayout)['preferences']
            if ($edge -and $client[0] -lt 1080) {
                $gap=$client[0]-$edge[0]-$edge[2]/2
                if ($gap -ge -1 -and $gap -le 32) {break}
            }
            if ($probe.Clock.Elapsed.TotalSeconds -ge $until) {throw 'Narrow toolbar did not match the client size'}
            [Threading.Thread]::Sleep(60)
        } while ($true)
        $report.ClientDips=$client
    }

    # Keep only the common base in the graph. Both real endpoints and
    # each candidate are hidden. A jump must still resolve the actual ID.
    Invoke-PageButton 'history-search-mode' -With 'commit-0','graph-row-0','preferences' -Without 'history-clear','history-options-close'
    Invoke-PageButton '全仓 ID'
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds $baseId $trace
    $only=Wait-PageRecord 'complete' $history
    if ($only.visible -ne 1 -or $only.first -cne $baseId) {throw 'Cannot prepare the isolated base'}
    Open-PageBases
    $bases=Wait-PageRecord 'ready'
    if ($bases.a -cne $a -or $bases.b -cne $b -or $bases.chosen -cne $baseId) {throw 'Incorrect original endpoints'}
    $mark=Get-ComparisonMark
    Invoke-PageButton 'base-apply' -With 'base-close','base-choice-0','base-swap'
    $based=Wait-PageRecord 'base-compare' $history
    if (!$based.ancestor_mode -or ($based.compared -join ',') -cne "$baseId,$b") {throw 'Wrong baseline'}

    Wait-PageComparison $mark $baseId $b
    Open-PageCandidates
    Assert-PageColumns 'candidates' 0 0 0 0 0
    Wait-PageFrame @('candidate-a-0','candidate-b-0','candidate-a-next','candidate-b-next','candidate-a-prev-disabled','candidate-b-prev-disabled') @('candidate-a-next-disabled','candidate-b-next-disabled')
    $initial=Read-PagerLayout
    Test-PageDoubleClick $initial
    Invoke-PageButton 'candidate-b-next'
    Assert-PageColumns 'candidate-page' 512 512 1 512 512
    Wait-PageFrame @('candidate-a-512','candidate-b-512','candidate-b-next-disabled') @('candidate-b-prev-disabled','candidate-b-cancel')
    Test-SingleColumnCancel $initial
    $probe.Key(0x1b)
    Wait-PageFrame @('viewer-candidates') @('candidates-close')
    Open-PageCandidates
    Assert-PageColumns 'candidates' 512 512 1 512 512
    Wait-PageFrame @('candidate-b-512','candidate-a-512')
    Test-PageJump $reference[$b][512] ''
    Assert-PageColumns 'candidates' 512 512 1 512 512

    # Backward paging lands on the prior page's last row. The opposite
    # column stays on its own page and responds to the keyboard independently.
    Wait-PageFrame @('candidate-b-512','candidate-a-512')
    $probe.Key(0x21)
    Assert-PageColumns 'candidate-page' 512 0 1 512 511
    Wait-PageFrame @('candidate-b-511','candidate-a-512') @('candidate-b-512')
    $probe.Key(0x25)
    $probe.Key(0x22)
    Assert-PageColumns 'candidate-page' 1024 0 0 1024 511
    Wait-PageFrame @('candidate-a-1024','candidate-b-511','candidate-a-next-disabled') @('candidate-a-prev-disabled','candidate-a-cancel')
    Assert-PagerGeometry $initial (Read-PagerLayout)
    Test-PageJump $reference[$a][1024] 'candidate-a-1024'
    Assert-PageColumns 'candidates' 1024 0 0 1024 511
    Wait-PageFrame @('candidate-a-1024','candidate-b-511')
    Invoke-PageButton 'candidate-a-prev'
    Assert-PageColumns 'candidate-page' 512 0 0 1023 511
    Wait-PageFrame @('candidate-a-1023','candidate-b-511')
    Test-PageJump $reference[$a][1023] 'candidate-a-1023'
    Assert-PageColumns 'candidates' 512 0 0 1023 511
    Wait-PageFrame @('candidate-a-1023','candidate-b-511') @('candidate-a-512','candidate-b-0')

    # Cancelling the dialog after starting another page must not paint
    # the old result into a reversed comparison, even if Git finishes late.
    Invoke-PageButton 'candidate-a-next' -Immediate
    $probe.Key(0x1b)
    Wait-PageFrame @('viewer-direct','viewer-bases') @('candidates-close')
    $mark=Get-ComparisonMark
    Invoke-PageButton 'viewer-direct' -With 'viewer-bases','swap' -Without 'candidates-close','base-close'
    $direct=Wait-PageRecord 'direct-compare' $history
    if (($direct.compared -join ',') -cne "$a,$b") {throw 'Original A lost in direct mode'}
    Wait-PageComparison $mark $a $b
    $mark=Get-ComparisonMark
    Invoke-PageButton 'swap' -With 'viewer-candidates','viewer-bases' -Without 'viewer-direct','candidates-close','base-close'
    $reversed=Wait-PageRecord 'direct-compare' $history
    if (($reversed.compared -join ',') -cne "$b,$a") {throw 'Wrong swap'}
    Wait-PageComparison $mark $b $a
    Open-PageCandidates -Direct
    Assert-PageColumns 'candidates' 0 0 0 0 0 -Reversed
    Wait-PageFrame @('candidate-a-0','candidate-b-0','candidate-a-prev-disabled','candidate-b-prev-disabled') @('candidate-a-next-disabled','candidate-b-next-disabled')
    Invoke-PageButton 'candidate-b-next'
    Assert-PageColumns 'candidate-page' 0 512 1 0 512 -Reversed
    Wait-PageFrame @('candidate-a-0','candidate-b-512','candidates-reset')
    Invoke-PageButton 'candidates-reset'
    Assert-PageColumns 'candidates' 0 0 0 0 0 -Reversed
    Wait-PageFrame @('candidate-a-0','candidate-b-0','candidate-b-prev-disabled') @('candidate-b-512','candidate-b-next-disabled')
    Invoke-PageButton 'candidates-close'
    Wait-PageFrame @('viewer-bases') @('candidates-close')
    Test-PendingExpressionComparison

    if ($report.Comparisons.Count -ne 11 -or $report.Located.Count -ne 4) {throw 'Missing comparison transitions or candidate visits'}
    $commands=@([RevGroveProbe]::ReadRecords($trace)|Where-Object {$_.Contains('"event":"start"')}|ForEach-Object {$_ | ConvertFrom-Json})
    if (@($commands|Where-Object {$_.argv -ccontains 'log' -and ($_.argv -clike '-G*')}).Count) {
        throw 'Navigating or refreshing the independent comparison submitted the expression'
    }
    $walks=@($commands|Where-Object {$_.argv -contains '--cherry-pick'})
    if (!$walks.Count -or $walks.argv -notcontains '--skip=1024' -or $walks.argv -notcontains '--skip=512') {throw 'Missing deep page reads'}
    foreach ($call in $walks) {
        if ($call.argv -notcontains 'log' -or $call.argv -notcontains '--max-count=513' -or
            $call.argv -notcontains '--topo-order' -or $call.argv -notcontains '--right-only' -or
            $call.argv -notcontains '--no-merges' -or
            ($call.argv -cnotcontains "$a...$b" -and $call.argv -cnotcontains "$b...$a")) {throw 'Unexpected candidate Git query'}
    }
    if (@($commands|Where-Object {$_.argv -contains 'fetch' -or $_.argv -contains 'ls-remote' -or $_.argv -contains 'cherry-pick'}).Count) {
        throw 'Unexpected remote or write operation'
    }
    $report.Walks=$walks.Count
}

try {
    $null=Invoke-PageGit @('init','--quiet','--template=','-b','left','.')
    $null=Invoke-PageGit @('config','--local','core.autocrlf','false')
    New-PageHistory
    $null=Invoke-PageGit @('read-tree','HEAD')
    $null=Invoke-PageGit @('checkout-index','--all')
    $a=Invoke-PageGit @('rev-parse','refs/heads/left')
    $b=Invoke-PageGit @('rev-parse','refs/heads/right')
    $baseId=Invoke-PageGit @('rev-parse','refs/heads/trunk')
    $before=Get-PageSnapshot
    $rawTotals=@{}
    $rawTotals[$a]=1026
    $rawTotals[$b]=515
    if ((Invoke-PageGit @('rev-list','--count','--left-right',"$a...$b",'--')) -notmatch '^1026\s+515$') {throw 'Wrong raw totals'}
    $reference=@{}
    $reference[$a]=@(Get-PageReference $b $a 1025)
    $reference[$b]=@(Get-PageReference $a $b 513)
    $report.Raw=@($rawTotals[$a],$rawTotals[$b])
    $report.Filtered=@($reference[$a].Count,$reference[$b].Count)
    $report.Boundaries=@($reference[$a][512],$reference[$a][1024],$reference[$b][512])
    if (!$FixtureOnly) {Test-PageWindow}
    if ((Get-PageSnapshot) -cne $before -or (Invoke-PageGit @('status','--porcelain'))) {throw 'Fixture state changed'}
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    if ($null -ne $probe) {
        try {
            if ($null -ne $probe.Child -and $probe.RequestClose() -and $probe.Child.WaitForExit(30000)) {
                $report.ExitCode=$probe.Child.ExitCode
            }
        } finally { $probe.Dispose() }
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report['ExitCode'] -ne 0) {$report.Passed=$false}
    }
    $report|ConvertTo-Json -Depth 5|Set-Content -LiteralPath "$dir\results.json" -Encoding utf8NoBOM
}
if (!$report.Passed) {throw 'Window did not exit cleanly'}
if ($FixtureOnly) {Write-Host 'PASS fixture only, full and paged Git orders match'}
else {Write-Host "PASS $($report.Pages.Count) snapshots, $($report.Located.Count) exact jumps. Single-column cancellation $($report.SingleColumnCancel)"}
