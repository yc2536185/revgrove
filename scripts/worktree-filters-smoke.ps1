#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=50,
    [switch]$ReadOnly
)
. "$PSScriptRoot\checkout-probe.ps1" -Suite worktree-filters -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.ReadOnly=[bool]$ReadOnly
$report.Suite='WorktreeFilters'

function Get-FilterIndex([string]$Path) {
    $roots=@((Invoke-CheckoutGit @('worktree','list','--porcelain')) -split '\r?\n' |
        Where-Object { $_.StartsWith('worktree ') } | ForEach-Object { [IO.Path]::GetFullPath($_.Substring(9)) })
    $slot=[Array]::IndexOf($roots,[IO.Path]::GetFullPath($Path))
    if ($slot -le 0) {throw "Missing linked checkout $Path"}
    return $slot
}

function Wait-FilteredTrees([string]$Id,[int]$Rows,[int]$Index,[string]$Status,[int]$Position=0) {
    $seen=@{Last=''}
    Wait-CheckoutCondition "$Id rows=$Rows source=$Index position=$Position $Status" {
        $prior=$seen.Last
        $seen.Last=''
        $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $active=$frame['tree-filter-active']
        $button=$frame[$Id]
        if (!$active -or !$button -or $button[2] -lt 10 -or $button[3] -lt 10 -or
            [Math]::Abs($button[0]-$active[0]) -gt 1 -or [Math]::Abs($button[1]-$active[1]) -gt 1 -or
            @($frame.Keys -cmatch '^hub-row-\d+$').Count -ne $Rows -or $frame['plan-confirm']) {return $false}
        for ($p=0; $p -lt $Rows; $p++) {if (!$frame["hub-row-$p"]) {return $false}}
        if ($Index -lt 0) {
            if (@($frame.Keys -cmatch '^hub-selected(-source)?-\d+$').Count -or $frame['tree-open'] -or
                $frame['tree-lock'] -or $frame['tree-remove'] -or $frame['tree-move']) {return $false}
        } else {
            if (!$frame["hub-selected-$Position"] -or !$frame["hub-selected-source-$Index"] -or
                !$frame["tree-$Status-$Index"]) {return $false}
            if ($Status -in 'missing','unavailable') {
                if (!$frame['tree-open-disabled'] -or $frame['tree-open'] -or $frame['tree-explorer'] -or
                    $frame['tree-remove'] -or $frame['tree-move']) {return $false}
            } elseif (!$frame['tree-open']) {return $false}
        }
        if ($ReadOnly -and ($frame['tree-lock'] -or $frame['tree-remove'] -or $frame['tree-move'])) {return $false}
        $seen.Last=($active+$button+$frame["hub-row-$Position"]) -join ','
        return $seen.Last -ceq $prior
    }
}

function Refresh-TreeFilter {
    $count=Get-CheckoutCount 'tree-filter-ready'
    $probe.Key(116)
    Wait-CheckoutCondition 'F5 published a new status batch' { (Get-CheckoutCount 'tree-filter-ready') -eq $count+1 }
}

# Files moved by this fixture are direct children of its fresh private directory.
function Move-FilterFixture([string]$From,[string]$To) {
    $parent=(Resolve-Path -LiteralPath $sample).ProviderPath
    $resolved=(Resolve-Path -LiteralPath $From).ProviderPath
    $target=[IO.Path]::GetFullPath($To)
    if ([IO.Path]::GetDirectoryName($resolved) -cne $parent -or [IO.Path]::GetDirectoryName($target) -cne $parent -or
        ((Get-Item -LiteralPath $resolved).Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        (Test-Path -LiteralPath $target)) {throw 'Invalid fixture destination or source'}
    Move-Item -LiteralPath $resolved -Destination $target -ErrorAction Stop
}

function Get-FilterState {
    $state=@(Invoke-CheckoutGit @('worktree','list','--porcelain')
        Invoke-CheckoutGit @('show-ref')
        Invoke-CheckoutGit @('config','--local','--list')
        foreach ($path in $repo,$dirty,$conflict,$ahead) {
            Invoke-CheckoutGit @('-C',$path,'ls-files','--stage')
            Invoke-CheckoutGit @('-C',$path,'status','--porcelain=v2','--branch')
            (Get-FileHash -LiteralPath "$path\sample.txt").Hash
        })
    return $state -join [char]10
}

try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Filter fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','trees@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.quotepath','false')
    [IO.File]::WriteAllText("$repo\sample.txt",'base')
    $null=Invoke-CheckoutGit @('add','sample.txt')
    $null=Invoke-CheckoutGit @('commit','-q','-m','base')
    $dirty="$sample\a-edited"
    $conflict="$sample\b-merge"
    $ahead="$sample\c-tracked"
    $missing="$sample\d-away"
    foreach ($path in $dirty,$conflict,$ahead,$missing) {
        $null=Invoke-CheckoutGit @('worktree','add','-q','-b',(Split-Path $path -Leaf),$path,'main')
    }
    [IO.File]::WriteAllText("$repo\sample.txt",'main')
    $null=Invoke-CheckoutGit @('commit','-q','-am','main changed')
    [IO.File]::WriteAllText("$conflict\sample.txt",'other')
    $null=Invoke-CheckoutGit @('-C',$conflict,'commit','-q','-am','conflicting edit')
    try {
        $null=Invoke-CheckoutGit @('-C',$conflict,'merge','--no-edit','main')
        throw 'Expected a real unresolved conflict'
    } catch {
        if ($_.Exception.Message -notlike 'Fixture Git failed (1)*') {throw}
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$conflict,'status','--porcelain')) 'UU sample.txt' 'real unresolved file'
    $null=Invoke-CheckoutGit @('-C',$ahead,'branch','--set-upstream-to=main')
    $null=Invoke-CheckoutGit @('-C',$ahead,'commit','--allow-empty','-q','-m','local change')
    Test-CheckoutValue ((Invoke-CheckoutGit @('-C',$ahead,'rev-list','--left-right','--count','HEAD...@{u}')) -replace '\s+',',') '1,1' 'local tracking ref differs both ways'
    Move-FilterFixture $missing "$sample\held"
    $a=Get-FilterIndex $dirty
    $b=Get-FilterIndex $conflict
    $c=Get-FilterIndex $ahead
    $d=Get-FilterIndex $missing
    if ($a -ge $b) {throw 'Fixture registration order changed'}
    $original=Get-FilterState
    [IO.File]::WriteAllText("$dirty\new.txt",'untracked')
    $before=Get-FilterState
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $probe.Start($start,$repo,[bool]$ReadOnly)
    Wait-CheckoutCondition 'opened isolated repository' { (Get-CheckoutCount 'history-complete') -gt 0 }
    Invoke-CheckoutStep 'manage-trees' 'trees-ready'
    Invoke-CheckoutClick 'hub-tree-dirty'
    Wait-FilteredTrees 'hub-tree-dirty' 2 $a 'ready'
    $probe.Key(40)
    Wait-FilteredTrees 'hub-tree-dirty' 2 $b 'ready' 1
    Refresh-TreeFilter
    Wait-FilteredTrees 'hub-tree-dirty' 2 $b 'ready' 1
    Invoke-CheckoutClick 'hub-tree-conflicts'
    Wait-FilteredTrees 'hub-tree-conflicts' 1 $b 'ready'
    Invoke-CheckoutClick 'hub-tree-diverged'
    Wait-FilteredTrees 'hub-tree-diverged' 1 $c 'upstream'
    Invoke-CheckoutClick 'hub-tree-unavailable'
    Wait-FilteredTrees 'hub-tree-unavailable' 1 $d 'missing'
    $probe.Key(13)
    Invoke-CheckoutClick 'hub-prunable'
    Wait-FilteredTrees 'hub-prunable' 1 $d 'missing'
    Invoke-CheckoutClick 'hub-tree-dirty'
    Wait-FilteredTrees 'hub-tree-dirty' 2 $a 'ready'
    Test-CheckoutValue (Get-FilterState) $before 'filters did not touch Git state'
    Test-CheckoutValue ([IO.File]::ReadAllText("$dirty\new.txt")) 'untracked' 'original user contents'
    # Simulate an external change. The selected result no longer qualifies.
    [IO.File]::Move("$dirty\new.txt","$sample\untracked.saved")
    foreach ($pass in 1,2) {
        Refresh-TreeFilter
        Wait-FilteredTrees 'hub-tree-dirty' 1 -1 'unselected'
        $probe.Key(13)
        Wait-FilteredTrees 'hub-tree-dirty' 1 -1 'unselected'
    }
    Test-CheckoutValue (Get-CheckoutCount 'worktree-open-verified') 0 'Enter never opened a missing or replacement tree'
    $probe.Key(40)
    Wait-FilteredTrees 'hub-tree-dirty' 1 $b 'ready'
    Invoke-CheckoutClick 'hub-filter'
    Send-CheckoutFieldText 'hub-filter' 'hub-tree-dirty' 'C-TRACKED'
    Wait-FilteredTrees 'hub-tree-dirty' 0 -1 'search-empty'
    Invoke-CheckoutClick 'hub-tree-diverged'
    Wait-FilteredTrees 'hub-tree-diverged' 1 $c 'upstream'
    $prior=Get-CheckoutCount 'history-complete'
    $probe.Key(13)
    Wait-CheckoutCondition 'Enter opened exactly the tracked checkout' {
        (Get-CheckoutCount 'worktree-open-verified') -eq 1 -and (Get-CheckoutCount 'history-complete') -gt $prior -and
            $probe.Title.Contains('c-tracked') -and (Get-CheckoutRegion 'tab-1') -and !(Get-CheckoutRegion 'close-hub')
    }
    Test-CheckoutValue (Get-FilterState) $original 'HEAD, refs, config, worktrees, conflicts and indexes unchanged'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no write issued by the application'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {
        if ($null -ne $probe.Child) { $report.ExitCode=Close-CheckoutPhase 'filters' }
    } finally {
        $probe.Dispose()
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report.ExitCode -ne 0) { $report.Passed=$false }
        $report|ConvertTo-Json -Depth 6|Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
    }
}
if (!$report.Passed) {throw 'Worktree filter window checks failed'}
Write-Host "PASS WorktreeFilters read-only=$ReadOnly $($report.Checks.Count) checks $($report.Clicks.Count) clicks."
