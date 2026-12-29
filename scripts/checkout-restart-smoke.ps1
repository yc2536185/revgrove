#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=50
)
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -Suite checkout-restart -TimeoutSeconds $TimeoutSeconds

# Substitute an exact directory copy while the app is closed. It has the
# same .git pointer, branch, object IDs, file data and visible path. Only
# the file identity of the checkout directory can distinguish it.
$profile=Join-Path $run 'data\session.json'
$away=Join-Path $sample 'held-original'
$copy=Join-Path $sample 'duplicate'
$report.Windows=[Collections.Generic.List[object]]::new()

function Move-RestartFixture([string]$From,[string]$To){
    foreach ($item in $From,$To){
        $path=[IO.Path]::GetFullPath($item)
        if ($path -cnotin @($linked,$away,$copy) -or [IO.Path]::GetDirectoryName($path) -cne $sample -or
            ((Test-Path -LiteralPath $path) -and ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint))){
            throw 'Unexpected restart fixture location'
        }
    }
    if (Test-Path -LiteralPath $To){throw 'Restart fixture destination is occupied'}
    for($try=0;;$try++){
        try { [IO.Directory]::Move($From,$To); return }
        catch [IO.IOException] {
            if ($try -ge 30 -or (Test-Path -LiteralPath $To)){throw}
            [Threading.Thread]::Sleep(100)
        }
    }
}
function Restore-RestartFixture {
    if (Test-Path -LiteralPath $away){
        if (Test-Path -LiteralPath $linked){Move-RestartFixture $linked $copy}
        Move-RestartFixture $away $linked
    }
}
function Set-RestartCopy {
    Move-RestartFixture $linked $away
    Move-RestartFixture $copy $linked
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $head 'substitute has the original commit'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'branch','--show-current')) 'topic' 'substitute has the original branch'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$linked\.git").Hash $pointerHash 'same private Git directory'
}
function Wait-RestartReady([string]$Title,[int]$Before=0){
    Wait-CheckoutCondition "verified checkout visible in $Title" {
        if ((Get-CheckoutCount 'history-complete') -le $Before -or !(Test-Path -LiteralPath $history)){return $false}
        $entry=[RevGroveProbe]::ReadRecords($history)|ConvertFrom-Json|Where-Object event -eq 'complete'|Select-Object -Last 1
        $entry -and $entry.selected -ceq $head -and $probe.Title.Contains($Title) -and
            (Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'problem') -and
            ([bool](Get-CheckoutRegion 'action-menu') -ne $readOnlyMode)
    }
}
function Wait-RestartRefusal([int]$Before=0){
    Wait-CheckoutCondition "$name refuses the substitute before loading" {
        if ((Get-CheckoutCount 'repository-open') -or (Get-CheckoutCount 'history-complete')){
            throw "$name loaded a same-path replacement instead of preserving the original checkout"
        }
        (Get-CheckoutCount 'checkout-unavailable') -gt $Before -and (Get-CheckoutRegion 'problem') -and
            (Get-CheckoutRegion 'tab-1') -and !(Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'action-menu')
    }
}
function Open-RestartClosedList([string]$Query,[bool]$ExpectOne) {
    Invoke-CheckoutClick 'palette'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' "::$Query"
    Wait-CheckoutCondition "closed tab search has one match $ExpectOne" {
        $view=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $view.Contains('palette-closed-mode') -and !$view.Contains('palette-row-1') -and
            $view.Contains('palette-row-0') -eq $ExpectOne -and $view.Contains('palette-closed-first') -eq $ExpectOne
    }
}
function Close-RestartLinked {
    Invoke-CheckoutClick 'tab-1' -Secondary
    Invoke-CheckoutClick 'tab-close'
    Wait-CheckoutCondition 'explicit close returned to main' {
        !(Get-CheckoutRegion 'tab-1') -and $probe.Title.Contains('中文 仓库') -and (Get-CheckoutRegion 'commit-0')
    }
}
function Test-RestartReopen([bool]$FromList) {
    $remaining=Read-RestartProfile 'closing linked tab' 1
    Test-CheckoutValue ([IO.Path]::GetFullPath($remaining.tab_checkouts[0].path)) $repo 'only the main checkout remains bound'
    $opens=Get-CheckoutCount 'repository-open'
    $loaded=Get-CheckoutCount 'history-complete'
    $refused=Get-CheckoutCount 'checkout-unavailable'
    if ($FromList) {
        Open-RestartClosedList 'linked' $true
        Invoke-CheckoutStep 'palette-closed-first' 'closed-tab-reopened'
    } else {
        Invoke-CheckoutClick 'tab-0' -Secondary
        Invoke-CheckoutStep 'tab-reopen' 'closed-tab-reopened'
    }
    Wait-CheckoutCondition "reopen $FromList retained original identity before loading" {
        if ((Get-CheckoutCount 'repository-open') -ne $opens -or (Get-CheckoutCount 'history-complete') -ne $loaded) {
            throw 'Recently closed tab followed a substitute'
        }
        (Get-CheckoutCount 'checkout-unavailable') -gt $refused -and (Get-CheckoutRegion 'problem') -and
            (Get-CheckoutRegion 'tab-1') -and !(Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'action-menu') -and
            !(Get-CheckoutRegion 'dismiss-palette')
    }
    $after=Read-RestartProfile 'recently closed reopen' 2
    $proof=($after.tab_checkouts|Where-Object {[IO.Path]::GetFullPath($_.path) -ieq $linked}).sha256
    Test-CheckoutValue $proof $owner 'reopening retained the original binding'
}
function Invoke-RestartWindow([string]$Name,[string]$Argument,[bool]$ReadOnlyMode,[scriptblock]$Steps) {
    $probe=[RevGroveProbe]::new()
    $layout=Join-Path $run "$Name.layout.json"
    $events=Join-Path $run "$Name.tsv"
    $history=Join-Path $run "$Name.history.jsonl"
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $start.Environment['REVGROVE_HISTORY_TRACE']=$history
    $window=[ordered]@{Name=$Name;ReadOnly=$ReadOnlyMode;Explicit=!!$Argument;ExitCode=$null}
    $report.Windows.Add($window)
    try {
        $probe.Start($start,$Argument,$ReadOnlyMode)
        & $Steps
        if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(20000)){throw "$Name did not exit"}
        $window.ExitCode=$probe.Child.ExitCode
        Test-CheckoutValue $window.ExitCode '0' "clean exit of $Name"
        Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' "no writes in $Name"
    } finally {
        $window.Opens=Get-CheckoutCount 'repository-open'
        $window.Unavailable=Get-CheckoutCount 'checkout-unavailable'
        $probe.Dispose()
        $window.Forced=$probe.Forced
    }
}
function Read-RestartProfile([string]$Phase,[int]$Expected) {
    $raw=[IO.File]::ReadAllText($profile)
    if ($raw -cmatch '[0-9a-f]{145}'){throw 'Raw checkout stamp was persisted'}
    $book=$raw|ConvertFrom-Json -AsHashtable
    Test-CheckoutValue $book.schema '2' "compatible schema after $Phase"
    Test-CheckoutValue $book.tab_checkouts.Count $Expected "bound tab count after $Phase"
    foreach ($binding in $book.tab_checkouts){
        if ($binding.workspace -ne 0 -or $binding.sha256 -cnotmatch '^[0-9a-f]{64}$' -or
            [IO.Path]::GetFullPath($binding.path) -notin @($repo,$linked)){throw "Unexpected local tab binding after $Phase"}
    }
    $book
}

try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    [IO.File]::WriteAllText("$repo\sample.txt",'restart')
    $null=Invoke-CheckoutGit @('add','--','sample.txt')
    $null=Invoke-CheckoutGit @('-c','user.name=Test','-c','user.email=test@example.invalid','commit','-q','--no-gpg-sign','-m','restart')
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','topic','--',$linked,'HEAD')
    $pointerHash=(Get-FileHash -LiteralPath "$linked\.git").Hash
    $index=Invoke-CheckoutGit @('-C',$linked,'rev-parse','--path-format=absolute','--git-path','index')
    $indexHash=(Get-FileHash -LiteralPath $index).Hash
    $mainHash=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
    Copy-Item -LiteralPath $linked -Destination $copy -Recurse -Force
    $space=@{name='Two checkouts';tabs=@($linked,$repo);selected=0}
    @{schema=2;library=@{current=0;spaces=@($space)}} | ConvertTo-Json -Depth 8 |
        Set-Content -LiteralPath $profile -Encoding utf8NoBOM
    Invoke-RestartWindow 'migrate' '' $false {
        Wait-RestartReady 'linked'
        $before=Get-CheckoutCount 'history-complete'
        Invoke-CheckoutClick 'tab-1'
        Wait-RestartReady '中文 仓库' $before
        Invoke-CheckoutClick 'tab-0'
        Wait-CheckoutCondition 'linked tab reselected' {$probe.Title.Contains('linked') -and (Get-CheckoutRegion 'commit-0')}
    }
    $migrated=[IO.File]::ReadAllText($profile)
    Set-RestartCopy
    Invoke-RestartWindow 'cold' '' $false {
        Wait-RestartRefusal
        $before=Get-CheckoutCount 'checkout-unavailable'
        $probe.Key(116)
        Wait-RestartRefusal $before
    }
    $blocked=Read-RestartProfile 'refusal' 2
    $previous=$migrated|ConvertFrom-Json -AsHashtable
    $owner=($previous.tab_checkouts|Where-Object {[IO.Path]::GetFullPath($_.path) -ieq $linked}).sha256
    $retained=($blocked.tab_checkouts|Where-Object {[IO.Path]::GetFullPath($_.path) -ieq $linked}).sha256
    Test-CheckoutValue $retained $owner 'refusal preserved the original binding'
    $beforeHash=(Get-FileHash -LiteralPath $profile).Hash
    Invoke-RestartWindow 'readonly' $linked $true {
        Wait-RestartRefusal
        Restore-RestartFixture
        $probe.Key(116)
        Wait-RestartReady 'linked'
    }
    Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $beforeHash 'read-only recovery preserved the profile'
    Set-RestartCopy
    Invoke-RestartWindow 'close-tab' $linked $false {
        Wait-RestartRefusal
        Invoke-CheckoutClick 'tab-1'
        Wait-RestartReady '中文 仓库'
        Invoke-CheckoutClick 'tab-0' -Secondary
        Invoke-CheckoutClick 'tab-close'
        Wait-CheckoutCondition 'explicit close left the main tab' {
            !(Get-CheckoutRegion 'tab-1') -and $probe.Title.Contains('中文 仓库') -and (Get-CheckoutRegion 'commit-0')
        }
        Test-RestartReopen $true
    }
    Invoke-RestartWindow 'closed-retained' '' $false {
        # The reopened binding survives process exit. The closed-tab list
        # itself is in memory only and is empty in this new process.
        Wait-RestartRefusal
        Open-RestartClosedList '' $false
        $probe.Key(27)
        Wait-CheckoutCondition 'empty closed list dismissed' {!(Get-CheckoutRegion 'dismiss-palette')}
        Invoke-CheckoutClick 'tab-0'
        Wait-RestartReady '中文 仓库'
        Close-RestartLinked
        Test-RestartReopen $false
        Close-RestartLinked
    }
    $closed=Read-RestartProfile 'explicit close' 1
    Test-CheckoutValue ([IO.Path]::GetFullPath($closed.tab_checkouts[0].path)) $repo 'only main checkout retained'
    Invoke-RestartWindow 'explicit' $linked $false {
        Wait-RestartReady 'linked'
        # An explicit launch prepends the requested checkout to the restored
        # paths. Assert the saved order before acting on the dormant main tab.
        Wait-CheckoutCondition 'explicit linked checkout followed by original main tab' {
            $space=([RevGroveProbe]::ReadShared($profile)|ConvertFrom-Json -AsHashtable).library.spaces[0]
            $space.tabs.Count -eq 2 -and $space.selected -eq 0 -and
                [IO.Path]::GetFullPath($space.tabs[0]) -ceq $linked -and
                [IO.Path]::GetFullPath($space.tabs[1]) -ceq $repo -and
                $probe.Title.Contains('linked') -and (Get-CheckoutRegion 'tab-1')
        }
        Invoke-CheckoutClick 'tab-1' -Secondary
        Invoke-CheckoutClick 'tab-close'
        Wait-CheckoutCondition 'main tab closed in the background' {
            !(Get-CheckoutRegion 'tab-1') -and $probe.Title.Contains('linked') -and (Get-CheckoutRegion 'commit-0')
        }
        $before=Get-CheckoutCount 'history-complete'
        Open-RestartClosedList '中文 仓库' $true
        $probe.Key(13)
        Wait-RestartReady '中文 仓库' $before
        Test-CheckoutValue (Get-CheckoutCount 'closed-tab-reopened') 1 'one explicit closed tab selection'
        Test-CheckoutValue (Get-CheckoutCount 'checkout-unavailable') 0 'no refusal for the restored main tab'
    }
    $opened=Read-RestartProfile 'explicit reopen' 2
    $replacement=($opened.tab_checkouts|Where-Object {[IO.Path]::GetFullPath($_.path) -ieq $linked}).sha256
    if (!$replacement -or $owner -ceq $replacement){throw 'Explicit reopen did not bind the replacement checkout'}
    Restore-RestartFixture
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $indexHash 'linked index unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$repo\.git\index").Hash $mainHash 'main index unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $head 'original linked HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'main HEAD unchanged'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {Restore-RestartFixture}
    catch {
        $report.Passed=$false
        $report.RestoreError=$_.Exception.Message
    }
    $report|ConvertTo-Json -Depth 6|Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
if (!$report.Passed){throw "Fixture recovery failed in $run"}
Write-Host "PASS $($report.Windows.Count) restarts and launches, $($report.Checks.Count) identity and recovery checks"
