#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=50,
    [switch]$ReadOnly
)
. "$PSScriptRoot\checkout-probe.ps1" -Suite worktree-sort -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.ReadOnly=[bool]$ReadOnly
$report.Suite='WorktreeSort'

function Wait-SortedTrees([string]$Order,[int[]]$Rows,[int]$Selected,[string]$Filter='hub-all') {
    $paint=@{Previous=''}
    Wait-CheckoutCondition "$Order $Filter order=$($Rows -join ',') selected=$Selected" {
        $prior=$paint.Previous
        $paint.Previous=''
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if (!$frame[$Filter] -or !$frame["tree-sort-$Order"] -or $frame['plan-preview'] -or $frame['plan-confirm'] -or
            ($frame[$Filter] -join ',') -cne ($frame['tree-filter-active'] -join ',') -or
            ($frame["tree-sort-$Order"] -join ',') -cne ($frame['tree-sort-active'] -join ',') -or
            @($frame.Keys -cmatch '^hub-row-\d+$').Count -ne $Rows.Count) {return $false}
        $edge=0
        $positions=foreach ($name in 'registered','branch','directory','conflicts') {
            $button=$frame["tree-sort-$name"]
            if (!$button -or $button[2] -lt 25 -or $button[3] -lt 18 -or
                $button[0]-$button[2]/2 -lt $edge -or $button[1] -ne $frame['tree-sort-active'][1]) {return $false}
            $edge=$button[0]+$button[2]/2
            $button
        }
        for ($p=0;$p -lt $Rows.Count;$p++) {
            $row=$frame["hub-row-$p"]
            if (!$row -or $row[3] -lt 35 -or ($row -join ',') -cne ($frame["tree-source-$($Rows[$p])"] -join ',')) {return $false}
        }
        if ($Selected -lt 0) {
            if (@($frame.Keys -cmatch '^hub-selected(-source)?-\d+$').Count -or $frame['tree-open'] -or
                $frame['tree-lock'] -or $frame['tree-unlock'] -or $frame['tree-remove'] -or $frame['tree-move']) {return $false}
        } else {
            $p=[Array]::IndexOf($Rows,$Selected)
            if (!$frame["hub-selected-$p"] -or !$frame["hub-selected-source-$Selected"] -or
                !$frame["tree-ready-$Selected"] -or !$frame['tree-open']) {return $false}
        }
        if (($ReadOnly -or $Selected -le 0) -and @($frame.Keys -cmatch '^tree-(lock|unlock|remove|move)(-disabled)?$').Count) {return $false}
        if ($ReadOnly -and @($frame.Keys -cmatch '^tree-(add|repair|prune|prune-now)$').Count) {return $false}
        $paint.Previous=($positions+$frame['hub-row-0']) -join ','
        return $prior -ceq $paint.Previous
    }
}

function Refresh-SortedTrees([string]$Event) {
    $before=Get-CheckoutCount $Event
    $probe.Key(116)
    Wait-CheckoutCondition "F5 -> $Event" { (Get-CheckoutCount $Event) -gt $before }
}

function Test-SortedWriteBinding {
    # Prove that this clean row can reach review. Do not confirm a removal,
    # even in this fixture. Keep the same row selected for the stale attempt.
    Invoke-CheckoutStep 'tree-remove' 'plan-ready'
    Wait-CheckoutCondition 'initial remove can be reviewed' {
        (Get-CheckoutRegion 'plan-confirm') -and (Get-CheckoutRegion 'plan-cancel')
    }
    Invoke-CheckoutClick 'plan-cancel'
    Wait-SortedTrees conflicts (2,1,0,3,4) 3
    $ready=Get-CheckoutCount 'plan-ready'
    $rejected=Get-CheckoutCount 'plan-rejected'
    $base=(Resolve-Path -LiteralPath $sample).ProviderPath
    if ((Resolve-Path -LiteralPath $twin).ProviderPath -cne "$base\c\中文" -or
        !(Test-Path -LiteralPath "$twin\.git" -PathType Leaf)) {throw 'Unexpected checkout fixture'}
    $held=Join-Path $base ('held-'+[guid]::NewGuid().ToString('N'))
    $substitute=Join-Path $base ('tested-'+[guid]::NewGuid().ToString('N'))
    # All registration fields and even the original .git pointer remain
    # the same. Only the root has been swapped since the row was displayed.
    [IO.Directory]::Move($twin,$held)
    try {
        $null=[IO.Directory]::CreateDirectory($twin)
        try {
            [IO.File]::Copy("$held\sample.txt","$twin\sample.txt")
            [IO.File]::Move("$held\.git","$twin\.git")
            try {
                Test-CheckoutValue (Get-SortedState) $before 'same registration and clean checkout in a different root'
                foreach ($button in 'tree-remove','plan-preview') {
                    Invoke-CheckoutStep $button 'plan-rejected'
                    Wait-CheckoutCondition "$button rejected without a confirmation control" {
                        (Get-CheckoutRegion 'plan-preview') -and (Get-CheckoutRegion 'plan-cancel') -and
                            !(Get-CheckoutRegion 'plan-confirm')
                    }
                }
                Test-CheckoutValue (Get-CheckoutCount 'plan-ready') $ready 'replacement never generated an actionable preview'
                Test-CheckoutValue (Get-CheckoutCount 'plan-rejected') ($rejected+2) 'preview and retry both rejected'
                Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no worktree write accepted'
                Invoke-CheckoutClick 'plan-cancel'
                Wait-SortedTrees conflicts (2,1,0,3,4) 3
            } finally { [IO.File]::Move("$twin\.git","$held\.git") }
        } finally { [IO.Directory]::Move($twin,$substitute) }
    } finally { [IO.Directory]::Move($held,$twin) }
    Refresh-SortedTrees 'tree-sort-ready'
    Wait-SortedTrees conflicts (2,1,0,3,4) 3
    Test-CheckoutValue (Get-SortedState) $before 'restored original checkout and index after rejection'
}

function Get-SortedState {
    $state=@(
        Invoke-CheckoutGit @('worktree','list','--porcelain')
        Invoke-CheckoutGit @('show-ref')
        Invoke-CheckoutGit @('config','--local','--list')
        foreach ($path in $repo,$dirty,$conflict,$twin,$detached) {
            Invoke-CheckoutGit @('-C',$path,'ls-files','--stage')
            Invoke-CheckoutGit @('-C',$path,'status','--porcelain=v2','--branch')
            (Get-FileHash -LiteralPath "$path\sample.txt").Hash
        }
    )
    return $state -join [char]10
}

try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Sort fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','trees@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.quotepath','false')
    [IO.File]::WriteAllText("$repo\sample.txt",'base')
    $null=Invoke-CheckoutGit @('add','sample.txt')
    $null=Invoke-CheckoutGit @('commit','-q','-m','base')
    $dirty="$sample\a\中文"
    $conflict="$sample\b\Alpha"
    $twin="$sample\c\中文"
    $detached="$sample\d\beta"
    $moved="$sample\e\中文"
    foreach ($dir in 'a','b','c','d','e') {$null=New-Item -ItemType Directory -Path "$sample\$dir"}
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','Zoo',$dirty,'main')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','a/中文',$conflict,'main')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','B-fix',$twin,'main')
    $null=Invoke-CheckoutGit @('worktree','add','-q','--detach',$detached,'main')
    [IO.File]::WriteAllText("$repo\sample.txt",'main')
    $null=Invoke-CheckoutGit @('commit','-q','-am','main changed')
    [IO.File]::WriteAllText("$dirty\sample.txt",'local edits')
    [IO.File]::WriteAllText("$conflict\sample.txt",'other')
    $null=Invoke-CheckoutGit @('-C',$conflict,'commit','-q','-am','conflicting edit')
    try {
        $null=Invoke-CheckoutGit @('-C',$conflict,'merge','--no-edit','main')
        throw 'Expected a real unresolved conflict'
    } catch {
        if ($_.Exception.Message -notlike 'Fixture Git failed (1)*') {throw}
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$conflict,'status','--porcelain')) 'UU sample.txt' 'real unresolved file'
    $before=Get-SortedState
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $probe.Start($start,$repo,[bool]$ReadOnly)
    Wait-CheckoutCondition 'opened isolated repository' { (Get-CheckoutCount 'history-complete') -gt 0 }
    $probe.Resize([int](1400*$probe.PixelScale()),[int](940*$probe.PixelScale()))
    Invoke-CheckoutStep 'manage-trees' 'trees-ready'
    Wait-SortedTrees registered (0,1,2,3,4) 0
    Invoke-CheckoutClick 'hub-row-1'
    Wait-SortedTrees registered (0,1,2,3,4) 1
    Invoke-CheckoutClick 'tree-sort-branch'
    Wait-SortedTrees branch (2,3,0,1,4) 1
    $probe.Key(38)
    Wait-SortedTrees branch (2,3,0,1,4) 0
    $probe.Key(40)
    Wait-SortedTrees branch (2,3,0,1,4) 1
    Invoke-CheckoutClick 'tree-sort-directory'
    Wait-SortedTrees directory (2,4,1,3,0) 1
    $probe.Key(40)
    Wait-SortedTrees directory (2,4,1,3,0) 3
    Invoke-CheckoutClick 'tree-sort-conflicts'
    Wait-SortedTrees conflicts (2,1,0,3,4) 3
    Test-CheckoutValue (Get-SortedState) $before 'sorting and navigation preserve Git and file contents'
    if (!$ReadOnly) { Test-SortedWriteBinding }

    # A local edit changes the rank of the selected checkout. A press from
    # the previous request must not carry into the new detail card.
    [IO.File]::WriteAllText("$twin\sample.txt",'new edit')
    $before=Get-SortedState
    if (!$ReadOnly) {
        $lock=Get-CheckoutRegion 'tree-lock'
        if (!$lock) {throw 'Missing lock preview control for the linked checkout'}
        $probe.Pointer(0x200,$lock[0],$lock[1],0)
        $probe.Pointer(0x201,$lock[0],$lock[1],1)
    }
    Refresh-SortedTrees 'tree-sort-ready'
    Wait-SortedTrees conflicts (2,1,3,0,4) 3
    if (!$ReadOnly) {$probe.Pointer(0x202,$lock[0],$lock[1],0)}
    Invoke-CheckoutClick 'hub-tree-dirty'
    Wait-SortedTrees conflicts (2,1,3) 2 hub-tree-dirty
    Invoke-CheckoutClick 'tree-sort-registered'
    Wait-SortedTrees registered (1,2,3) 2 hub-tree-dirty
    Invoke-CheckoutClick 'tree-sort-branch'
    Wait-SortedTrees branch (2,3,1) 2 hub-tree-dirty
    Invoke-CheckoutClick 'hub-all'
    $probe.Resize([int](890*$probe.PixelScale()),[int](790*$probe.PixelScale()))
    Wait-CheckoutCondition 'narrow manager sidebar is painted' {
        $field=Get-CheckoutRegion 'hub-filter'
        $field -and $field[2] -lt 300 -and $probe.ClientSizeDips()[0] -lt 940
    }
    Wait-SortedTrees branch (2,3,0,1,4) 2
    $probe.Key(40)
    Wait-SortedTrees branch (2,3,0,1,4) 3
    Test-CheckoutValue (Get-SortedState) $before 'F5 and filtering preserve linked checkout edits'

    # Move a fresh private checkout externally. The new registration has the
    # same basename, branch and HEAD, and a different full path and source ID.
    $base=(Resolve-Path -LiteralPath $sample).ProviderPath
    if ((Resolve-Path -LiteralPath $twin).ProviderPath -cne "$base\c\中文" -or
        (Resolve-Path -LiteralPath "$sample\e").ProviderPath -cne "$base\e" -or
        [IO.Path]::GetFullPath($moved) -cne "$base\e\中文" -or (Test-Path -LiteralPath $moved)) {throw 'Invalid private fixture move'}
    $null=Invoke-CheckoutGit @('worktree','move',$twin,$moved)
    $twin=$moved
    Refresh-SortedTrees 'trees-ready'
    Wait-SortedTrees branch (2,4,0,1,3) -1
    $probe.Key(13)
    Invoke-CheckoutClick 'tree-sort-directory'
    Wait-SortedTrees directory (2,3,1,4,0) -1
    Refresh-SortedTrees 'trees-ready'
    Wait-SortedTrees directory (2,3,1,4,0) -1
    $probe.Key(38)
    Wait-SortedTrees directory (2,3,1,4,0) 0
    Invoke-CheckoutClick 'hub-tree-dirty'
    Wait-SortedTrees directory (2,1,4) 2 hub-tree-dirty
    Invoke-CheckoutClick 'hub-row-2'
    Wait-SortedTrees directory (2,1,4) 4 hub-tree-dirty
    Invoke-CheckoutClick 'tree-sort-conflicts'
    Wait-SortedTrees conflicts (2,1,4) 4 hub-tree-dirty
    [IO.File]::WriteAllText("$twin\sample.txt",'base')
    $before=Get-SortedState
    Refresh-SortedTrees 'tree-filter-ready'
    Wait-SortedTrees conflicts (2,1) -1 hub-tree-dirty
    $probe.Key(13)
    Wait-SortedTrees conflicts (2,1) -1 hub-tree-dirty
    Test-CheckoutValue (Get-CheckoutCount 'worktree-open-verified') 0 'Enter cannot open a replacement checkout'
    $probe.Key(40)
    Wait-SortedTrees conflicts (2,1) 2 hub-tree-dirty
    Invoke-CheckoutClick 'hub-all'
    Wait-SortedTrees conflicts (2,1,0,3,4) 2
    Invoke-CheckoutClick 'tree-sort-branch'
    Wait-SortedTrees branch (2,4,0,1,3) 2
    $probe.Key(35)
    Wait-SortedTrees branch (2,4,0,1,3) 3
    Invoke-CheckoutClick 'tree-sort-directory'
    Wait-SortedTrees directory (2,3,1,4,0) 3
    $prior=Get-CheckoutCount 'history-complete'
    $probe.Key(13)
    Wait-CheckoutCondition 'Enter opens the selected detached checkout after resort' {
        (Get-CheckoutCount 'worktree-open-verified') -eq 1 -and (Get-CheckoutCount 'history-complete') -gt $prior -and
            $probe.Title.Contains('beta') -and (Get-CheckoutRegion 'tab-1') -and !(Get-CheckoutRegion 'close-hub')
    }
    Test-CheckoutValue (Get-SortedState) $before 'refs, config, worktrees, conflicts, files and indexes unchanged'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'application performed no write'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {
        if ($null -ne $probe.Child) { $report.ExitCode=Close-CheckoutPhase 'sort' }
    } finally {
        $probe.Dispose()
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report.ExitCode -ne 0) { $report.Passed=$false }
        $report|ConvertTo-Json -Depth 6|Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
    }
}
if (!$report.Passed) {throw 'Worktree sort window checks failed'}
Write-Host "PASS WorktreeSort read-only=$ReadOnly $($report.Checks.Count) checks $($report.Clicks.Count) clicks."
