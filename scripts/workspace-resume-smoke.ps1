#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite workspace-resume -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

$profile=Join-Path $run 'data\session.json'
$second=Join-Path $sample 'second'
$away=Join-Path $sample 'retained'
$standIn=Join-Path $sample 'replacement'
$draft='工作空间草稿只属于主检出'
$locations=@{Original=$linked;Replacement=$standIn}

function Get-ResumeBook {
    return ([RevGroveProbe]::ReadShared($profile) | ConvertFrom-Json -AsHashtable).library
}
function Move-ResumeFixture([string]$From,[string]$To) {
    $expected=Join-Path ([IO.Path]::GetTempPath()) "sg-workspace-resume-window-$id"
    if ($sample -cne $expected -or $id -cnotmatch '^[a-f0-9]{32}$' -or
        ([IO.File]::GetAttributes($sample) -band [IO.FileAttributes]::ReparsePoint)) {throw 'Invalid sample root.'}
    foreach($path in $From,$To) {
        if ($path -cnotin @($linked,$away,$standIn) -or [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($path)) -cne $sample) {throw 'Invalid fixture path.'}
    }
    # Only rename a fixture at its last successful location. Its .git pointer
    # (linked worktree) or config (separate clone) must still be the original.
    if ($From -ceq $locations.Original -and $To -cin @($linked,$away)) {
        $owner='Original'
        $marker=Join-Path $From '.git'
    } elseif ($From -ceq $locations.Replacement -and $To -cin @($linked,$standIn)) {
        $owner='Replacement'
        $marker=Join-Path $From '.git\config'
    } else {throw 'Unexpected fixture move.'}
    for ($attempt=0; ; $attempt++) {
        if (Test-Path -LiteralPath $To) {throw "Fixture destination already occupied: $To"}
        foreach ($item in $From,"$From\.git",$marker) {
            if ([IO.File]::GetAttributes($item) -band [IO.FileAttributes]::ReparsePoint) {throw 'Unexpected fixture link.'}
        }
        if ((Get-FileHash -LiteralPath $marker).Hash -cne $markers[$owner]) {throw "Changed fixture identity: $From"}
        try { [IO.Directory]::Move($From,$To); break }
        catch {
            # A Git child can briefly retain its working directory. Do not
            # retry an occupied destination or advance to the next move.
            $code=$_.Exception.GetBaseException().HResult -band 0xffff
            if ($code -notin 5,32,33 -or $attempt -ge 30 -or (Test-Path -LiteralPath $To)) {throw}
            [Threading.Thread]::Sleep(100)
        }
    }
    $locations[$owner]=$To
}
function Restore-ResumeFixtures {
    if ($locations.Replacement -ceq $linked) {Move-ResumeFixture $linked $standIn}
    if ($locations.Original -ceq $away) {Move-ResumeFixture $away $linked}
}
function Open-ResumeComposer {
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick '已暂存'
    Wait-CheckoutCondition 'staged controls ready' {(Get-CheckoutRegion '取消暂存文件') -and (Get-CheckoutRegion '提交已暂存的修改')}
    Invoke-CheckoutClick '提交已暂存的修改'
    Wait-CheckoutCondition 'current index approved' {(Get-CheckoutRegion 'run-action') -and (Get-CheckoutRegion 'commit-message')}
}
function Resume-WorkspaceTab([string]$Button,[string]$Alias) {
    $previous=Get-CheckoutCount 'history-complete'
    Invoke-CheckoutStep $Button 'workspace-resumed'
    Wait-CheckoutCondition "continued exact selected checkout $Alias" {
        (Get-CheckoutCount 'history-complete') -gt $previous -and $probe.Title.Contains($Alias) -and
            (Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'catalog-search')
    }
}
function Test-ResumeUnavailable([int]$Prior) {
    Wait-CheckoutCondition 'offline or substituted root remains unavailable' {
        (Get-CheckoutCount 'checkout-unavailable') -gt $Prior -and (Get-CheckoutRegion 'tab-1') -and
            !(Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'action-menu')
    }
}

function Test-CopiedWorkspaceOwner {
    # A and its copy initially select the very same X. Visiting X in the copy
    # must not consume the checkout identity needed for A's next continuation.
    Invoke-CheckoutClick 'tab-1'
    Wait-CheckoutCondition 'A selected the linked checkout X' {
        $probe.Title.Contains('Filter Beta') -and (Get-CheckoutRegion 'commit-0') -and (Get-CheckoutRegion 'action-menu')
    }
    Invoke-CheckoutClick 'overview'
    Invoke-CheckoutClick 'duplicate-workspace'
    $before=Get-CheckoutCount 'history-complete'
    Invoke-CheckoutStep 'library-save' 'workspace-overview'
    Wait-CheckoutCondition 'copy opened X and can resume A' {
        (Get-CheckoutCount 'history-complete') -gt $before -and (Get-CheckoutRegion 'workspace-resume-0') -and
            (Get-CheckoutRegion 'workspace-4') -and $probe.Title.Contains('Filter Beta')
    }
    $book=Get-ResumeBook
    Test-CheckoutValue $book.current '4' 'copied workspace active'
    foreach ($i in 0,4) {
        $space=$book.spaces[$i]
        Test-CheckoutValue ([IO.Path]::GetFullPath($space.tabs[$space.selected])) $linked "workspace $i selected X"
    }
    Invoke-CheckoutClick 'tab-0'
    Wait-CheckoutCondition 'copy switched to the other checkout Y' {
        $probe.Title.Contains('Filter Alpha') -and (Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'catalog-search')
    }
    Invoke-CheckoutClick 'tab-1' -Secondary
    Invoke-CheckoutClick 'tab-close'
    Wait-CheckoutCondition 'copy retired X and kept Y' {
        !(Get-CheckoutRegion 'tab-1') -and (Get-CheckoutRegion 'tab-0') -and $probe.Title.Contains('Filter Alpha')
    }
    $book=Get-ResumeBook
    Test-CheckoutValue $book.spaces[4].tabs.Count '1' 'copy now has only one tab'
    Test-CheckoutValue ([IO.Path]::GetFullPath($book.spaces[4].tabs[0])) $repo 'copy retained Y'
    Test-CheckoutValue ([IO.Path]::GetFullPath($book.spaces[0].tabs[$book.spaces[0].selected])) $linked 'A still requests X'

    # Z is a different clone at exactly X's path, even with the same branch
    # and commit. On failure, close the window before attempting any cleanup.
    Move-ResumeFixture $linked $away
    Move-ResumeFixture $standIn $linked
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $base 'Z shares the original tip'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'branch','--show-current')) 'topic' 'Z shares the original branch'
    Invoke-CheckoutClick 'overview'
    $opened=Get-CheckoutCount 'repository-open'
    $prior=Get-CheckoutCount 'checkout-unavailable'
    Invoke-CheckoutStep 'workspace-resume-0' 'workspace-resumed'
    Wait-CheckoutCondition 'A rejected Z without loading its history or enabling writes' {
        if ((Get-CheckoutCount 'repository-open') -gt $opened) {throw 'Resuming A accepted the replacement checkout Z'}
        (Get-CheckoutCount 'checkout-unavailable') -gt $prior -and $probe.Title.Contains('Filter Beta') -and
            (Get-CheckoutRegion 'problem') -and (Get-CheckoutRegion 'tab-1') -and
            !(Get-CheckoutRegion 'catalog-search') -and !(Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'action-menu')
    }
    Test-CheckoutValue (Get-ResumeBook).current '0' 'rejected checkout belongs to A'
    Restore-ResumeFixtures
    $prior=Get-CheckoutCount 'history-complete'
    $probe.Key(116)
    Wait-CheckoutCondition 'A recovered the original X on F5' {
        (Get-CheckoutCount 'history-complete') -gt $prior -and $probe.Title.Contains('Filter Beta') -and
            (Get-CheckoutRegion 'commit-0') -and (Get-CheckoutRegion 'action-menu') -and !(Get-CheckoutRegion 'problem')
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $base 'X unchanged after recovery'
    Invoke-CheckoutClick 'tab-0'
    Wait-CheckoutCondition 'A returned to its original first tab' { $probe.Title.Contains('Filter Alpha') -and (Get-CheckoutRegion 'commit-0') }
}

try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Workspace Resume')
    $null=Invoke-CheckoutGit @('config','--local','user.email','workspace@example.invalid')
    [IO.File]::WriteAllText("$repo\seed.txt",'base')
    $null=Invoke-CheckoutGit @('add','--','seed.txt')
    $null=Invoke-CheckoutGit @('commit','--quiet','-m','base')
    $base=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','topic','--',$linked,'HEAD')
    foreach($copy in $second,$standIn) {
        $null=Invoke-CheckoutGit @('-C',$sample,'clone','--quiet','--no-recurse-submodules','--no-local','--branch','topic','--',$repo,$copy)
    }
    $markers=@{
        Original=(Get-FileHash -LiteralPath "$linked\.git").Hash
        Replacement=(Get-FileHash -LiteralPath "$standIn\.git\config").Hash
    }
    [IO.File]::WriteAllText("$repo\seed.txt",'staged only here')
    $null=Invoke-CheckoutGit @('add','--','seed.txt')
    $a=@{name='ReviewOriginUnique';repos=@(
        @{path=$repo;alias='Filter Alpha';pinned=$true;verified_root=$true},
        @{path=$linked;alias='Filter Beta';pinned=$true;verified_root=$true},
        @{path=$second;alias='Filter Gamma';verified_root=$true},
        @{path=$standIn;alias='Pinned control';pinned=$true;verified_root=$true}
    );tabs=@($repo,$linked);selected=0}
    $b=@{name='SecondSpace';repos=@(
        @{path=$second;alias='Second Alpha';verified_root=$true},
        @{path=$linked;alias='Second Beta';verified_root=$true}
    );tabs=@($second,$linked);selected=1}
    $c=@{name='EmptySpace';repos=@();tabs=@();selected=0}
    $d=@{name='NoRestore';repos=@(@{path=$repo;verified_root=$true});tabs=@($repo);start_empty=$true}
    @{schema=2;library=@{current=0;spaces=@($a,$b,$c,$d)}} | ConvertTo-Json -Depth 8 |
        Set-Content -LiteralPath $profile -Encoding utf8NoBOM

    Start-CheckoutWindow ''
    Open-ResumeComposer
    $probe.Text($draft)
    Invoke-CheckoutClick 'cancel-action'
    $opens=Get-CheckoutCount 'repository-open'
    Invoke-CheckoutClick 'palette'
    Wait-CheckoutCondition 'palette ready' {Get-CheckoutRegion 'dismiss-palette'}
    $probe.Text('ReviewOriginUnique')
    Wait-CheckoutCondition 'only the current workspace matches' {(Get-CheckoutRegion 'palette-row-0') -and !(Get-CheckoutRegion 'palette-row-1')}
    Invoke-CheckoutStep 'palette-row-0' 'workspace-kept'
    Wait-CheckoutCondition 'current-space route preserves staged view' {(Get-CheckoutRegion '取消暂存文件') -and !(Get-CheckoutRegion 'catalog-search')}
    Invoke-CheckoutClick 'overview'
    Invoke-CheckoutClick 'view-1'
    Wait-CheckoutCondition 'pin filter includes the search control and excludes the unpinned match' {
        (Get-CheckoutRegion 'library-3') -and !(Get-CheckoutRegion 'library-2')
    }
    Invoke-CheckoutClick 'catalog-search'
    $probe.Text('Filter')
    Wait-CheckoutCondition 'first half of query removes only the pinned control' {
        (Get-CheckoutRegion 'library-0') -and (Get-CheckoutRegion 'library-1') -and !(Get-CheckoutRegion 'library-3')
    }
    Invoke-CheckoutStep 'workspace-0' 'workspace-kept'
    Wait-CheckoutCondition 'current-space click kept pinned filter and selection' {
        (Get-CheckoutRegion 'library-0') -and (Get-CheckoutRegion 'library-1') -and
            !(Get-CheckoutRegion 'library-2') -and !(Get-CheckoutRegion 'library-3')
    }
    $probe.Text(' Alpha')
    Wait-CheckoutCondition 'typing continues the same search' {
        (Get-CheckoutRegion 'library-0') -and !(Get-CheckoutRegion 'library-1') -and !(Get-CheckoutRegion 'library-2')
    }
    Invoke-CheckoutClick 'workspace-manage'
    Invoke-CheckoutStep 'ws-activate' 'workspace-profiles-saved'
    Wait-CheckoutCondition 'manager keeps the filtered list' {
        !(Get-CheckoutRegion 'ws-activate') -and (Get-CheckoutRegion 'library-0') -and !(Get-CheckoutRegion 'library-1')
    }
    $probe.Text('x')
    Wait-CheckoutCondition 'manager restores search focus without another click' {
        (Get-CheckoutRegion 'clear-catalog') -and !(Get-CheckoutRegion 'library-0')
    }
    Test-CheckoutValue (Get-CheckoutCount 'repository-open') $opens 'no tab reload on any current-space route'
    Wait-CheckoutCondition 'only an eligible other workspace offers resume' {
        (Get-CheckoutRegion 'workspace-resume-1') -and !(Get-CheckoutRegion 'workspace-resume-0') -and
            !(Get-CheckoutRegion 'workspace-resume-2') -and !(Get-CheckoutRegion 'workspace-resume-3')
    }
    $lock=[IO.File]::Open("$run\data\session.lock",[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
    try {
        Invoke-CheckoutStep 'workspace-resume-1' 'workspace-switch-blocked'
        Test-CheckoutValue (Get-ResumeBook).current '0' 'failed save leaves prior space selected'
        Test-CheckoutValue (Get-CheckoutCount 'repository-open') $opens 'failed save did not retire the previous tab'
    } finally { $lock.Dispose() }
    Resume-WorkspaceTab 'workspace-resume-1' 'Second Beta'
    Test-CheckoutValue (Get-ResumeBook).spaces[1].selected '1' 'second slot restored'
    Invoke-CheckoutClick 'overview'
    Invoke-CheckoutStep 'workspace-0' 'workspace-overview'
    Wait-CheckoutCondition 'ordinary workspace button still opens the catalog' {Get-CheckoutRegion 'catalog-search'}

    Move-ResumeFixture $linked $away
    Invoke-CheckoutClick 'workspace-manage'
    Invoke-CheckoutClick 'ws-select-1'
    $prior=Get-CheckoutCount 'checkout-unavailable'
    Invoke-CheckoutStep 'ws-resume' 'workspace-resumed'
    Test-ResumeUnavailable $prior
    Move-ResumeFixture $standIn $linked
    $prior=Get-CheckoutCount 'checkout-unavailable'
    $probe.Key(116)
    Test-ResumeUnavailable $prior
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $base 'substitute HEAD retained'
    Restore-ResumeFixtures
    $prior=Get-CheckoutCount 'history-complete'
    $probe.Key(116)
    Wait-CheckoutCondition 'exact original restored after F5' {(Get-CheckoutCount 'history-complete') -gt $prior -and (Get-CheckoutRegion 'commit-0')}
    Invoke-CheckoutClick 'overview'
    Invoke-CheckoutClick 'workspace-manage'
    Invoke-CheckoutClick 'ws-select-0'
    Resume-WorkspaceTab 'ws-resume' 'Filter Alpha'
    Open-ResumeComposer
    $before=Get-CheckoutCount 'history-complete'
    Invoke-CheckoutStep 'run-action' 'write-ok'
    Wait-CheckoutCondition 'commit result refreshed' {(Get-CheckoutCount 'history-complete') -gt $before}
    Test-CheckoutValue (Invoke-CheckoutGit @('log','-1','--format=%s')) $draft 'original in-memory draft retained'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $base 'linked HEAD untouched'
    Test-CheckoutValue ([RevGroveProbe]::ReadShared($profile).Contains($draft)) 'False' 'draft absent from profile'
    Test-CopiedWorkspaceOwner
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '1' 'only the explicit sample commit wrote Git'

    Restart-CheckoutReadOnly
    $hash=(Get-FileHash -LiteralPath $profile).Hash
    Invoke-CheckoutClick 'overview'
    Resume-WorkspaceTab 'workspace-resume-1' 'Second Beta'
    Invoke-CheckoutClick 'tab-0'
    Wait-CheckoutCondition 'readonly selection changed' {$probe.Title.Contains('Second Alpha') -and (Get-CheckoutRegion 'commit-0')}
    Invoke-CheckoutClick 'overview'
    Resume-WorkspaceTab 'workspace-resume-0' 'Filter Alpha'
    Invoke-CheckoutClick 'overview'
    Resume-WorkspaceTab 'workspace-resume-1' 'Second Alpha'
    Invoke-CheckoutClick 'overview'
    Invoke-CheckoutStep 'workspace-2' 'workspace-overview'
    Wait-CheckoutCondition 'empty workspace has no tab fallback' {(Get-CheckoutRegion 'home-readonly') -and !(Get-CheckoutRegion 'home-init') -and !(Get-CheckoutRegion 'tab-0')}
    Invoke-CheckoutStep 'workspace-3' 'workspace-overview'
    Wait-CheckoutCondition 'start-empty workspace keeps only its catalog' {(Get-CheckoutRegion 'library-0') -and !(Get-CheckoutRegion 'tab-0')}
    Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $hash 'readonly navigation leaves session file unchanged'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'readonly session issued no writes'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    $report.FixturesAtFailure=$locations.Clone()
    throw
} finally {
    # Save the first failure and the pre-cleanup locations in results.json.
    # Secondary failures belong in the log and must not mask that exception.
    try {Stop-CheckoutWindow} catch {
        if (!$report.Contains('Failure')) {throw}
        Write-Host "Window cleanup failed: $($_.Exception.Message)"
    }
    if ($locations.Original -ceq $away) {
        try {
            if ($null -eq $report.ExitCode) {throw 'Window exit not confirmed.'}
            Restore-ResumeFixtures
            Write-Host 'Restored both temporary fixtures after window exit.'
        } catch {
            Write-Host "Fixture cleanup stopped: $($_.Exception.Message)"
        }
    }
}
if (!$report.Passed) {throw 'Workspace resume did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks and $($report.Clicks.Count) clicks for workspace continuation and focus."
