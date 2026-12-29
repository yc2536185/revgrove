#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite workspace-refresh -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

$profile = Join-Path $run 'data\session.json'
$team = Join-Path $sample 'second'
$hidden = Join-Path $sample 'hidden'
$offline = Join-Path $sample 'offline'

function Copy-RefreshSample([string] $Path) {
    if ($Path -cnotin @($team,$hidden,$offline) -or [IO.Path]::GetDirectoryName($Path) -cne $sample) {throw 'Unknown fixture target.'}
    $null = Invoke-CheckoutGit @('-C',$sample,'clone','-q','--no-local','--no-recurse-submodules','--',$repo,$Path)
}

function Wait-RefreshPaused([string] $Name) {
    Wait-CheckoutCondition $Name {
        (Get-CheckoutRegion 'summary-halted') -and (Get-CheckoutRegion 'resume-checks') -and
            !(Get-CheckoutRegion 'summary-targeted') -and !(Get-CheckoutRegion 'tab-1')
    }
}
function Test-RefreshDirty([int] $Only) {
    Invoke-CheckoutClick 'view-3'
    Wait-CheckoutCondition "only requested dirty row $Only appeared" {
        $layoutNow = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        (($layoutNow.Keys -match '^library-\d+$') -join ',') -ceq "library-$Only" -and $layoutNow['summary-halted']
    }
    Invoke-CheckoutClick 'view-0'
}
function Test-RefreshScope {
    foreach ($event in 'write-ok','summary-refresh','summary-resume','bulk-open') {
        Test-CheckoutValue (Get-CheckoutCount $event) '0' "no $event during targeted refresh"
    }
    Test-CheckoutValue (Get-CheckoutCount 'repository-open') '1' 'no new checkout was opened'
}

try {
    $null = Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    [IO.File]::WriteAllText("$repo\seed.txt",'seed')
    $null = Invoke-CheckoutGit @('add','--','seed.txt')
    $null = Invoke-CheckoutGit @('-c','user.name=Refresh Test','-c','user.email=refresh@example.invalid','commit','-q','-m','seed')
    $null = Invoke-CheckoutGit @('worktree','add','-q','-b','linked','--',$linked,'HEAD')
    Copy-RefreshSample $team
    Copy-RefreshSample $hidden
    foreach ($path in $linked,$team,$hidden) { [IO.File]::WriteAllText("$path\seed.txt",'sample modified') }
    $entries = @(
        @{path=$repo;alias='00 Main';verified_root=$true}
        @{path=$linked;alias='01 Team Linked';verified_root=$true}
        @{path=$team;alias='02 Team Other';verified_root=$true}
        @{path=$hidden;alias='03 Control';verified_root=$true}
        @{path=$offline;alias='04 Offline';verified_root=$true}
        for ($i=5; $i -lt 4096; $i++) {
            @{path=(Join-Path $sample "never-queried-$i");alias="Z-$i";verified_root=$true}
        }
    )
    $space = @{name='Refresh';repos=$entries;tabs=@($repo);selected=0}
    @{schema=2;choices=@{manual_summary=$true};library=@{current=0;spaces=@($space)}} | ConvertTo-Json -Depth 9 |
        Set-Content -LiteralPath $profile -Encoding utf8NoBOM

    Start-CheckoutWindow ''
    Invoke-CheckoutClick 'overview'
    Wait-RefreshPaused 'manual mode starts paused'
    Invoke-CheckoutClick 'view-3'
    Wait-CheckoutCondition 'no dirty rows were checked in the background' {Get-CheckoutRegion 'clear-catalog'}
    Invoke-CheckoutClick 'view-0'
    Invoke-CheckoutStep 'refresh-item-1' 'summary-targeted count=1'
    Wait-RefreshPaused 'single linked row checked while paused'
    Test-RefreshDirty 1

    # The linked row was checked before. It must leave the dirty filter.
    [IO.File]::WriteAllText("$linked\seed.txt",'seed')
    Invoke-CheckoutClick 'catalog-select'
    foreach ($i in 1,2,3) { Invoke-CheckoutClick "library-$i" }
    Invoke-CheckoutClick 'catalog-search'
    $probe.Text('Team')
    Wait-CheckoutCondition 'third selected path hidden by search' {
        (Get-CheckoutRegion 'library-1') -and (Get-CheckoutRegion 'library-2') -and !(Get-CheckoutRegion 'library-3')
    }
    $probe.Resize(925,656)
    Wait-CheckoutCondition 'compact selection controls remain available' {
        foreach ($button in 'bulk-refresh','bulk-pin','bulk-group','bulk-linked','bulk-open','bulk-cancel') {
            $box = Get-CheckoutRegion $button
            if (!$box -or $box[0] -lt 0 -or $box[0] + $box[2]/2 -gt 925 -or $box[1] + $box[3]/2 -gt 656) {return $false}
        }
        return $true
    }
    Invoke-CheckoutStep 'bulk-refresh' 'summary-targeted count=2'
    Wait-RefreshPaused 'two visible picks refreshed without touching hidden picks'
    Invoke-CheckoutClick 'bulk-cancel'
    $probe.Key(27)
    Wait-CheckoutCondition 'all row titles visible again' {Get-CheckoutRegion 'library-3'}
    Test-RefreshDirty 2
    Invoke-CheckoutStep 'refresh-item-4' 'summary-targeted count=1'
    Wait-RefreshPaused 'unavailable row recorded'
    Invoke-CheckoutClick 'view-6'
    Wait-CheckoutCondition 'only requested failure can be retried' {
        (Get-CheckoutRegion 'library-4') -and (Get-CheckoutRegion 'retry-checks') -and !(Get-CheckoutRegion 'library-5')
    }
    Copy-RefreshSample $offline
    Invoke-CheckoutStep 'retry-checks' 'summary-retry'
    Wait-CheckoutCondition 'only the recovered failure was retried' {
        (Get-CheckoutRegion 'clear-catalog') -and !(Get-CheckoutRegion 'retry-checks') -and (Get-CheckoutRegion 'summary-halted')
    }
    Test-RefreshDirty 2
    Test-RefreshScope
    Test-CheckoutValue (([RevGroveProbe]::ReadShared($profile)|ConvertFrom-Json -AsHashtable).library.spaces[0].repos.Count) '4096' 'catalog size preserved'
    Restart-CheckoutReadOnly
    $hash = (Get-FileHash -LiteralPath $profile).Hash
    Invoke-CheckoutClick 'overview'
    Invoke-CheckoutStep 'refresh-item-2' 'summary-targeted count=1'
    Wait-RefreshPaused 'readonly refresh remains available while paused'
    Test-RefreshDirty 2
    Test-RefreshScope
    Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $hash 'no shared profile writes from readonly window'
    foreach ($path in $team,$hidden) {
        Test-CheckoutValue ([IO.File]::ReadAllText("$path\seed.txt")) 'sample modified' 'sample edits retained'
    }
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Workspace refresh did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks and $($report.Clicks.Count) clicks for targeted dashboard refresh."
