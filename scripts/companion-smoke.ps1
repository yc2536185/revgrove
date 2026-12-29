#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$steps=@(
    'side-group-0','double=wt-1','event=2,history-complete','tab-0','history-search','text=Initial UI fixture',
    'event=1,history-filtered','expect=commit-1','absent=commit-0',
    'right=tab-1','expect=tab-readonly','tab-separate','event=1,window-independent',
    'companion=feature,separate','expect=history-clear','expect=commit-1','absent=commit-0',
    'right=tab-1','tab-readonly','event=1,window-readonly','companion=feature,readonly',
    'expect=history-clear','expect=commit-1','absent=commit-0','history-clear',
    'key=112','text=在只读窗口打开当前仓库','key=13','event=2,window-readonly','companion=main,readonly',
    'expect=tab-0','expect=tab-1','absent=tab-2','expect=action-menu'
)
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample tabset -NoCapture -Steps $steps -ReportDirectory
$layout=Get-Content "$dir\data\session.json" -Raw|ConvertFrom-Json
$space=$layout.library.spaces[0]
if ($space.tabs.Count -ne 2 -or $space.selected -ne 0 -or
    [IO.Path]::GetFileName($space.tabs[0]) -ne 'main' -or [IO.Path]::GetFileName($space.tabs[1]) -ne 'feature') {
    throw "A companion changed the parent session in $dir"
}
$log=Get-Content "$dir\events.tsv" -Raw
if ($log -match '\twrite-' -or [regex]::Matches($log,'\twindow-readonly').Count -ne 2 -or
    [regex]::Matches($log,'\thistory-complete').Count -ne 2) {throw 'Unexpected commands, writes or mixed window telemetry'}
$other=@('right=tab-0','absent=tab-separate','tab-readonly','event=1,window-readonly','companion=main,readonly','absent=action-menu')
$readonly=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample tabset -NoCapture -ReadOnly -Steps $other -ReportDirectory
if (Test-Path "$readonly\data\session.json") {throw 'The read-only copy wrote its session'}
foreach ($outer in $dir,$readonly) {
    foreach ($leaf in 'main','feature') {
        if ((git.exe -C "$outer\$leaf" status --porcelain) -or $LASTEXITCODE) {throw "Unexpected Git changes to $leaf"}
    }
}
# A detached source window never writes a verified root to the profile. Its
# child must therefore receive the original identity even after a failed F5.
. "$PSScriptRoot\checkout-probe.ps1" -Suite checkout -RustExe $RustExe
$inner=Join-Path $repo 'inner'
$meta=Join-Path $inner '.git'
$offline=Join-Path $sample 'original.git'
$copy=Join-Path $sample 'replacement.git'
$history=Join-Path $run 'history.jsonl'
$report.Companions=[Collections.Generic.List[object]]::new()

function Move-CompanionMetadata([string]$From,[string]$To) {
    foreach ($path in $From,$To) {
        if ([IO.Path]::GetFullPath($path) -cnotin @($meta,$offline,$copy) -or
            ((Test-Path -LiteralPath $path) -and ((Get-Item -Force -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint))) {
            throw 'Unexpected nested fixture path'
        }
    }
    [IO.Directory]::Move($From,$To)
}
function Start-CompanionFixture([bool]$ReadOnlyMode,[string]$Stamp) {
    $info=New-CheckoutProcess $exe
    $info.Environment['REVGROVE_DATA_DIR']="$run\data"
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_TIMINGS']=$events
    $info.Environment['REVGROVE_HISTORY_TRACE']=$history
    $probe.StartDetached($info,$inner,$ReadOnlyMode,$Stamp)
}
function Wait-InnerHistory([int]$Before,[bool]$ReadOnlyMode) {
    Wait-CheckoutCondition 'original nested checkout and expected write access' {
        if ((Get-CheckoutCount 'history-complete') -le $Before -or !(Test-Path -LiteralPath $history)) {return $false}
        $last=[RevGroveProbe]::ReadRecords($history) | ConvertFrom-Json | Where-Object event -eq 'complete' | Select-Object -Last 1
        $last -and $last.selected -ceq $innerHead -and $probe.Title.StartsWith('inner ') -and
            (Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'problem') -and
            ([bool](Get-CheckoutRegion 'action-menu') -ne $ReadOnlyMode)
    }
}
function Wait-CompanionBlocked([int]$Prior,[int]$Opens,[string]$Scenario) {
    Wait-CheckoutCondition "$Scenario rejected before repository-open" {
        if ((Get-CheckoutCount 'repository-open') -gt $Opens) {throw "$Scenario accepted a different checkout ($($probe.Title))"}
        (Get-CheckoutCount 'checkout-unavailable') -gt $Prior -and (Get-CheckoutRegion 'problem') -and
            (Get-CheckoutRegion 'tab-0') -and !(Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'action-menu')
    }
}
function Get-CompanionLaunch([bool]$ReadOnlyMode) {
    $button,$signal,$caption=if ($ReadOnlyMode) {'tab-readonly','window-readonly','只读'} else {'tab-separate','window-independent','独立窗口'}
    Invoke-CheckoutClick 'tab-0' -Secondary
    Invoke-CheckoutStep $button $signal
    $launch=[ordered]@{Button=$button;ReadOnly=$ReadOnlyMode;Stamp='';ExitCode=$null}
    $report.Companions.Add($launch)
    $owned=@{Window=$null}
    try {
        # Only the exact copied executable on this probe's private desktop.
        # Match by PID as well as by parent before reading its launch options.
        Wait-CheckoutCondition "$button spawned a real companion" {
            $owned.Window=$probe.AttachCompanion('','')
            $null -ne $owned.Window
        }
        $child=$owned.Window
        $launch.Pid=$child.Child.Id
        $filter="ProcessId=$($launch.Pid) AND ParentProcessId=$($probe.Child.Id)"
        $process=Get-CimInstance -ClassName Win32_Process -Filter $filter -Property ExecutablePath,CommandLine
        if (!$process -or $process.ExecutablePath -ine $exe) {throw 'Unexpected companion executable or parent'}
        $launch.Command=$process.CommandLine
        Wait-CheckoutCondition "$button child displayed its actual mode" {
            $child.Observe()
            $child.Title.EndsWith('只读') -or $child.Title.EndsWith('独立窗口')
        }
        $launch.Title=$child.Title
        if (!$launch.Title.EndsWith($caption)) {throw "Incorrect companion mode: $($launch.Title)"}
        # Older builds have no stamp. Retain that evidence and replay their
        # actual options too, so a fallback to the parent has a visible cause.
        $flags=if ($ReadOnlyMode) {' --read-only'} else {''}
        $pattern='^(?:"[^"]+"|[^\s"]+) --new-window'+$flags+'(?: --companion-checkout ([01][0-9a-f]{144}))? -- "?([^"]+)"?$'
        if ($launch.Command -inotmatch $pattern) {throw "Unexpected companion arguments: $($launch.Command)"}
        $launch.Stamp=[string]$Matches[1]
        if ([IO.Path]::GetFullPath($Matches[2]) -ine $inner) {throw 'Companion was given the wrong directory'}
        if (!$child.RequestClose() -or !$child.Child.WaitForExit(15000)) {throw 'Companion did not exit'}
        $launch.ExitCode=$child.Child.ExitCode
        Test-CheckoutValue $launch.ExitCode '0' "$button child closed normally"
        return $launch
    } finally {
        if ($owned.Window) {
            $owned.Window.Dispose()
            $launch.Forced=$owned.Window.Forced
        }
    }
}
function Test-CompanionReplay($Launch) {
    # Children intentionally drop REVGROVE_* instrumentation. Replay the observed
    # flags in a separately instrumented private window, never arbitrary text.
    $probe=[RevGroveProbe]::new()
    $prefix=Join-Path $run $Launch.Button
    $events="$prefix.tsv"
    $layout="$prefix.json"
    $history="$prefix.jsonl"
    try {
        Start-CompanionFixture $Launch.ReadOnly $Launch.Stamp
        Wait-CompanionBlocked 0 0 "$($Launch.Button) launch replay"
        Test-CheckoutValue (Get-CheckoutCount 'history-complete') '0' 'no history before recovery'
        if (!$Launch.Stamp -or !$Launch.Title.StartsWith('inner ')) {throw 'Missing original nested checkout identity'}
        if ($Launch.ReadOnly) {Move-CompanionMetadata $meta $copy}
        Move-CompanionMetadata $offline $meta
        $probe.Key(116)
        Wait-InnerHistory 0 $Launch.ReadOnly
        Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'replay did not write Git'
        if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(15000)) {throw 'Replay did not exit'}
        $Launch.ReplayExitCode=$probe.Child.ExitCode
        Test-CheckoutValue $Launch.ReplayExitCode '0' 'companion replay exited normally'
    } finally {
        $probe.Dispose()
        $Launch.ReplayForced=$probe.Forced
    }
}

try {
    $null=New-Item -ItemType Directory -Path $inner
    foreach ($path in $repo,$inner) {
        $null=Invoke-CheckoutGit @('-C',$path,'init','--quiet','--template=','-b','main')
        [IO.File]::WriteAllText("$path\fixture.txt",[IO.Path]::GetFileName($path))
        $null=Invoke-CheckoutGit @('-C',$path,'add','--','fixture.txt')
        $null=Invoke-CheckoutGit @('-C',$path,'-c','user.name=Companion','-c','user.email=fixture@example.invalid',
            'commit','--quiet','--no-gpg-sign','-m','fixture')
    }
    $outerHead=Invoke-CheckoutGit @('rev-parse','HEAD')
    $innerHead=Invoke-CheckoutGit @('-C',$inner,'rev-parse','HEAD')
    $report.OuterHead=$outerHead
    $report.InnerHead=$innerHead
    $indexHash=(Get-FileHash -LiteralPath "$meta\index").Hash
    Copy-Item -LiteralPath $meta -Destination $copy -Recurse -Force
    Start-CompanionFixture $false ''
    Wait-InnerHistory 0 $false
    foreach ($readOnlyMode in $false,$true) {
        $prior=Get-CheckoutCount 'checkout-unavailable'
        $opens=Get-CheckoutCount 'repository-open'
        Move-CompanionMetadata $meta $offline
        if ($readOnlyMode) {
            Move-CompanionMetadata $copy $meta
            Test-CheckoutValue (Invoke-CheckoutGit @('-C',$inner,'rev-parse','HEAD')) $innerHead 'substitute has the same HEAD'
        } else {
            Test-CheckoutValue (Invoke-CheckoutGit @('-C',$inner,'rev-parse','HEAD')) $outerHead 'Git would discover the parent'
        }
        $probe.Key(116)
        Wait-CompanionBlocked $prior $opens 'detached source'
        $before=Get-CheckoutCount 'history-complete'
        $launch=Get-CompanionLaunch $readOnlyMode
        Test-CompanionReplay $launch
        $probe.Key(116)
        Wait-InnerHistory $before $false
    }
    Test-CheckoutValue $report.Companions[0].Stamp $report.Companions[1].Stamp 'same original identity in both child launches'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $outerHead 'outer HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$inner,'rev-parse','HEAD')) $innerHead 'inner HEAD unchanged'
    foreach ($folder in $meta,$copy) {Test-CheckoutValue (Get-FileHash -LiteralPath "$folder\index").Hash $indexHash 'index unchanged'}
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'source issued no writes'
    Test-CheckoutValue (Test-Path -LiteralPath "$run\data\session.json") 'False' 'no shared profile before exit'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {Stop-CheckoutWindow} finally {
        if (Test-Path -LiteralPath $offline) {
            if (Test-Path -LiteralPath $meta) {Move-CompanionMetadata $meta $copy}
            Move-CompanionMetadata $offline $meta
        }
    }
}
if (Test-Path -LiteralPath "$run\data\session.json") {
    $report.Passed=$false
    $report.Failure="Detached window wrote a shared session on exit in $run"
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
    throw $report.Failure
}
if (!$report.Passed) {throw "Unexpected exit in $run"}
Write-Host "PASS $($steps.Count+$other.Count) original steps and $($report.Checks.Count) nested checkout, child launch and instrumented replay checks"
