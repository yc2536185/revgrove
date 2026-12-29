#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=50,
    [switch]$ReadOnly
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite workspace-tabs -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$profile=Join-Path $run 'data\session.json'
$report.ReadOnly=[bool]$ReadOnly
$draft='仅在原工作树中提交'
function Read-SpaceTabBook {
    return ([RevGroveProbe]::ReadShared($profile) | ConvertFrom-Json -AsHashtable).library
}

function Wait-SpaceTabs([int]$Count,[bool]$Across=$true) {
    $paint=@{Previous=''}
    Wait-CheckoutCondition "cross-space=$Across tab results=$Count" {
        $previous=$paint.Previous
        $paint.Previous=''
        $f=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        if (!$f['palette-tab-scope'] -or $f.Contains('palette-all-spaces') -ne $Across -or
            $f.Contains('palette-space-tab-first') -ne ($Across -and $Count -gt 0) -or
            @($f.Keys -cmatch '^palette-row-\d+$').Count -ne $Count) {return $false}
        for($i=0;$i -lt $Count;$i++) { if (!$f["palette-row-$i"]) {return $false} }
        $paint.Previous=($f['palette-input'] + $f['palette-tab-scope'] + $f['palette-row-0']) -join ','
        return $paint.Previous -ceq $previous
    }
}

function Find-SpaceTabs([string]$Query,[int]$Count,[bool]$Across=$true) {
    Invoke-CheckoutClick 'palette'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' $Query
    Wait-SpaceTabs $Count $Across
}

function Invoke-RecentTab([string]$Title,[switch]$Unavailable,[switch]$Mouse) {
    $opensBefore=Get-CheckoutCount 'repository-open'
    $historyBefore=Get-CheckoutCount 'history-complete'
    $resumesBefore=Get-CheckoutCount 'tab-resumed'
    $switchesBefore=Get-CheckoutCount 'workspace-resumed'
    $reload=[int](!$Unavailable -and !$ReadOnly)
    Invoke-CheckoutClick 'palette'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>RecentTab'
    Wait-CheckoutCondition "exact recent tab command available=$(!$Unavailable)" {
        $f=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $f['palette-query-RecentTab'] -and $f['dismiss-palette'] -and !$f['palette-row-1'] -and
            $f.Contains('palette-command-RecentTab') -eq (!$Unavailable) -and
            $f.Contains('palette-row-0') -eq (!$Unavailable)
    }
    if ($Unavailable) { $probe.Key(27) }
    elseif ($Mouse) { Invoke-CheckoutClick 'palette-command-RecentTab' }
    else { $probe.Key(13) }
    Wait-CheckoutCondition "recent tab ended on $Title with $reload cache resume" {
        !(Get-CheckoutRegion 'dismiss-palette') -and $probe.Title.Contains($Title) -and
            (Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'catalog-search') -and
            (Get-CheckoutCount 'history-complete') -eq $historyBefore+$reload
    }
    Test-CheckoutValue (Get-CheckoutCount 'tab-resumed') ($resumesBefore+$reload) 'normal cache activation'
    Test-CheckoutValue (Get-CheckoutCount 'repository-open') ($opensBefore+$reload) 'only an evicted checkout reopened'
    Test-CheckoutValue (Get-CheckoutCount 'workspace-resumed') $switchesBefore 'recent command stayed in this workspace'
    Test-CheckoutValue (Get-CheckoutCount 'closed-tab-reopened') 0 'no closed tab was restored'
}

function Open-SpaceDraft {
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick '已暂存'
    Wait-CheckoutCondition 'original staged entry visible' {
        (Get-CheckoutRegion '取消暂存文件') -and (Get-CheckoutRegion '提交已暂存的修改')
    }
    Invoke-CheckoutClick '提交已暂存的修改'
    Wait-CheckoutCondition 'composer ready' {(Get-CheckoutRegion 'run-action') -and (Get-CheckoutRegion 'commit-message')}
}

function Select-SpaceTab([string]$Title,[int]$Space,[int]$Slot,[switch]$Keyboard) {
    $resumed=Get-CheckoutCount 'workspace-resumed'
    $prior=Get-CheckoutCount 'history-complete'
    if ($Keyboard) {$probe.Key(13)} else {Invoke-CheckoutClick 'palette-space-tab-first'}
    Wait-CheckoutCondition "exact checkout $Title in space $Space" {
        (Get-CheckoutCount 'workspace-resumed') -eq $resumed+1 -and
            (Get-CheckoutCount 'history-complete') -gt $prior -and
            $probe.Title.Contains($Title) -and (Get-CheckoutRegion 'commit-0') -and
            !(Get-CheckoutRegion 'dismiss-palette') -and !(Get-CheckoutRegion 'catalog-search')
    }
    if (!$ReadOnly) {
        $book=Read-SpaceTabBook
        Test-CheckoutValue $book.current $Space 'selected workspace persisted'
        Test-CheckoutValue $book.spaces[$Space].selected $Slot 'selected original slot persisted'
    }
}

try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','user.name','Workspace tabs')
    $null=Invoke-CheckoutGit @('config','user.email','tabs@example.invalid')
    [IO.File]::WriteAllText("$repo\seed.txt",'base')
    $null=Invoke-CheckoutGit @('add','seed.txt')
    $null=Invoke-CheckoutGit @('commit','-q','-m','base')
    $base=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','review','--',$linked,'HEAD')
    $reference=Join-Path $sample 'reference'
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','reference','--',$reference,'HEAD')
    [IO.File]::WriteAllText("$repo\seed.txt",'staged')
    $null=Invoke-CheckoutGit @('add','seed.txt')
    $a=@{name='研发';repos=@(@{path=$repo;alias='主目录';verified_root=$true});tabs=@($repo);selected=0}
    $b=@{name='固件';groups=@('调试');repos=@(
        @{path=$repo;alias='主目录';verified_root=$true},
        @{path=$linked;alias='待复核';group='调试';verified_root=$true},
        @{path=$reference;alias='对照树';verified_root=$true}
    );tabs=@($repo,$linked,$reference);selected=0}
    $c=@{name='仅目录';repos=@(@{path=$repo;alias='主目录';verified_root=$true});tabs=@($repo);start_empty=$true}
    # The two existing matrix variants cover both eviction and warm activation.
    $warm=if ($ReadOnly) {2} else {1}
    @{schema=2;warm_tabs=$warm;library=@{current=0;spaces=@($a,$b,$c)}}|ConvertTo-Json -Depth 8|
        Set-Content -LiteralPath $profile -Encoding utf8NoBOM
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $before=(Get-FileHash -LiteralPath $profile).Hash
    $probe.Start($start,'',[bool]$ReadOnly)
    Wait-CheckoutCondition 'original workspace opened' {
        (Get-CheckoutCount 'history-complete') -ge 1 -and $probe.Title.Contains('主目录') -and (Get-CheckoutRegion 'palette')
    }
    if (!$ReadOnly) {
        Open-SpaceDraft
        Send-CheckoutFieldText 'commit-message' 'run-action' $draft
        Invoke-CheckoutClick 'cancel-action'
        Wait-CheckoutCondition 'draft kept in memory' {!(Get-CheckoutRegion 'run-action') -and (Get-CheckoutRegion 'palette')}
    }
    $opens=Get-CheckoutCount 'repository-open'
    Find-SpaceTabs ':主目录' 1 $false
    Invoke-CheckoutClick 'palette-tab-scope'
    Wait-SpaceTabs 2
    Invoke-CheckoutClick 'palette-tab-scope'
    Wait-SpaceTabs 1 $false
    Invoke-CheckoutClick 'dismiss-palette'
    Find-SpaceTabs ':*固件 调试 LINKED' 1
    Test-CheckoutValue (Get-CheckoutCount 'repository-open') $opens 'no inactive repository opened by search'
    if (!$ReadOnly) {
        $lock=[IO.File]::Open("$run\data\session.lock",[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
        try {
            Invoke-CheckoutStep 'palette-space-tab-first' 'workspace-switch-blocked'
            $state=Read-SpaceTabBook
            Test-CheckoutValue $state.current 0 'failed switch kept origin'
            Test-CheckoutValue $state.spaces[1].selected 0 'failed switch kept prior destination'
            Test-CheckoutValue (Get-CheckoutCount 'repository-open') $opens 'failed switch retained open tab'
        } finally { $lock.Dispose() }
        Find-SpaceTabs ':*固件 调试 LINKED' 1
    }
    Select-SpaceTab '待复核' 1 1 -Keyboard
    # Slot zero has the same checkout as the previous space, but no visit here.
    Invoke-RecentTab '待复核' -Unavailable
    Invoke-CheckoutStep 'tab-2' 'history-complete'
    Wait-CheckoutCondition 'second linked tree opened' { $probe.Title.Contains('对照树') -and (Get-CheckoutRegion 'commit-0') }
    Invoke-RecentTab '待复核'
    Invoke-RecentTab '对照树' -Mouse
    Find-SpaceTabs ':*研发 主目录' 1
    Select-SpaceTab '主目录' 0 0
    Invoke-RecentTab '主目录' -Unavailable
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain')) 'M  seed.txt' 'original staged file retained'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'navigation never issued a write'
    if (!$ReadOnly) {
        $saved=(Read-SpaceTabBook).spaces[1]
        $order=@($saved.tabs | ForEach-Object { [IO.Path]::GetFullPath($_) })
        Test-CheckoutValue ($order -join '|') "$repo|$linked|$reference" 'recent navigation preserved tab order'
        Test-CheckoutValue $saved.selected 2 'the second recent command selected the reference tree'
        Open-SpaceDraft
        $previous=Get-CheckoutCount 'history-complete'
        Invoke-CheckoutStep 'run-action' 'write-ok'
        Wait-CheckoutCondition 'explicit commit refreshed' {(Get-CheckoutCount 'history-complete') -gt $previous}
        Test-CheckoutValue (Invoke-CheckoutGit @('log','-1','--format=%s')) $draft 'exact original draft survived both switches'
        Test-CheckoutValue ([RevGroveProbe]::ReadShared($profile).Contains($draft)) $false 'draft never persisted'
    } else {
        Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $base 'read-only HEAD unchanged'
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $base 'linked tip unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'status','--porcelain')) '' 'linked tree clean'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$reference,'rev-parse','HEAD')) $base 'reference tip unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$reference,'status','--porcelain')) '' 'reference tree clean'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {
        if ($null -ne $probe.Child) { $report.ExitCode=Close-CheckoutPhase 'workspace-tabs' }
    } finally {
        $probe.Dispose()
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report.ExitCode -ne 0) { $report.Passed=$false }
        if ($ReadOnly -and $report.Passed -and (Get-FileHash -LiteralPath $profile).Hash -cne $before) {
            $report.Failure='read-only lookup changed the session'
            $report.Passed=$false
        }
        $report|ConvertTo-Json -Depth 6|Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
    }
}
if (!$report.Passed) {throw 'Workspace tab checks failed'}
Write-Host "PASS WorkspaceTabs read-only=$ReadOnly $($report.Checks.Count) checks $($report.Clicks.Count) clicks."
