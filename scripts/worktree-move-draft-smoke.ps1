#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Normal','Closed','Replaced','Occupied','Saved')] [string] $Case = 'All',
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

if ($Case -eq 'All') {
    foreach ($item in 'Normal','Closed','Replaced','Occupied','Saved') {
        & $PSCommandPath -RustExe $RustExe -Case $item -TimeoutSeconds $TimeoutSeconds -ErrorAction Stop
    }
    return
}
. "$PSScriptRoot\checkout-probe.ps1" -Suite worktree-move-draft -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

$report.Case = $Case
$report.SharingViolations=0
$destination = Join-Path $sample 'moved 中文'
$backup = Join-Path $sample 'retained'
$other = Join-Path $sample 'independent'
$subject = '只属于移动工作树的草稿'
$session = Join-Path $run 'data\session.json'
$trace = Join-Path $run 'occupied-git.jsonl'

function Read-MoveFrame {
    return [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
}

function Invoke-MoveAction([string] $Button, [string] $Expected) {
    $start = [RevGroveProbe]::ReadRecords($events).Count
    Invoke-CheckoutClick $Button
    Wait-CheckoutCondition "$Button -> $Expected" {
        $log = [RevGroveProbe]::ReadRecords($events)
        $seen = $false
        for ($n=$start; $n -lt $log.Count; $n++) {
            $event = ($log[$n] -split '\t')[-1]
            if ($event -ceq $Expected) {
                if ($seen) {throw "Duplicate $event for $Button. Inspect $run."}
                $seen = $true
            } elseif ($event -cin 'plan-ready','plan-rejected','write-error','write-ok') {
                throw "$Button received $event instead of $Expected. Inspect $run."
            }
        }
        return $seen
    }
}

function Test-OccupiedPreflight([int] $Start) {
    # Empty/relative input is rejected before WorktreePlan::relocate. Only
    # an absolute destination gets as far as the linked checkout's index check.
    $rows = @([RevGroveProbe]::ReadRecords($trace) | Select-Object -Skip $Start | ConvertFrom-Json -AsHashtable)
    $checks = @($rows | Where-Object {
        $_.event -ceq 'start' -and $_.argv -ccontains 'ls-files' -and
            $_.argv -ccontains '--stage' -and $_.argv -ccontains '-v' -and $_.argv -ccontains '--others'
    })
    Test-CheckoutValue $checks.Count '1' 'occupied preview reached the Git move preflight exactly once'
    $task = @($rows | Where-Object { $_.sid -ceq $checks[0].sid })
    $roots = @($task | Where-Object event -eq 'def_repo')
    Test-CheckoutValue $roots.Count '1' 'one source worktree was checked'
    Test-CheckoutValue ([IO.Path]::GetFullPath($roots[0].worktree)) $linked 'preflight checked the linked checkout'
    $finished = @($task | Where-Object { $_.event -ceq 'exit' -and $_.code -eq 0 })
    Test-CheckoutValue $finished.Count '1' 'source index check succeeded before refusal'
}

function Wait-OccupiedDiff {
    # The history list is ready before the selected patch. In particular,
    # diff-tree may still own the fixture as its working directory.
    Wait-CheckoutCondition 'independent tab displayed its own completed Git patch' {
        if ((Get-CheckoutCount 'diff-ready') -lt 2 -or !$probe.Title.Contains('Independent') -or
            !(Get-CheckoutRegion 'commit-0')) {return $false}
        $records=@([RevGroveProbe]::ReadRecords($trace) | ConvertFrom-Json -AsHashtable)
        $reads=@($records | Where-Object {
            $_.event -ceq 'start' -and $_.argv -ccontains 'diff-tree' -and $_.argv -ccontains '--patch' -and
                $_.argv -ccontains $independent -and $_.argv -ccontains 'tracked.txt'
        })
        if (!$reads.Count) {return $false}
        $last=$reads[-1].sid
        $task=@($records | Where-Object { $_.sid -ceq $last })
        $root=@($task | Where-Object event -ceq 'def_repo')
        $exit=@($task | Where-Object event -ceq 'exit')
        return $root.Count -eq 1 -and [IO.Path]::GetFullPath($root[0].worktree) -ceq $destination -and
            $exit.Count -eq 1 -and $exit[0].code -eq 0
    }
}

function Move-FixtureDirectory([string] $From, [string] $To) {
    $root=Join-Path ([IO.Path]::GetTempPath()) "sg-worktree-move-draft-window-$id"
    if ($id -cnotmatch '^[a-f0-9]{32}$' -or $sample -cne $root -or
        ($From -ceq $destination) -eq ($To -ceq $destination)) {throw 'Unexpected fixture move'}
    foreach ($path in $From,$To) {
        if ($path -cnotin @($destination,$backup,$other) -or [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($path)) -cne $root) {
            throw 'Unexpected fixture location.'
        }
    }
    # A process can release its working directory slightly after the Git
    # exit record. Only retry this private test rename, never a UI command,
    # operation, preflight or assertion. Never replace a destination.
    for ($attempt=0; ; $attempt++) {
        if (Test-Path -LiteralPath $To) {throw 'Fixture destination already exists'}
        foreach ($item in $root,$From,(Join-Path $From '.git')) {
            if ([IO.File]::GetAttributes($item) -band [IO.FileAttributes]::ReparsePoint) {throw 'Unexpected fixture link'}
        }
        if ($From -ceq $other -or $To -ceq $other) {
            if ((Get-FileHash -LiteralPath (Join-Path $From '.git\index')).Hash -cne $independentIndex) {
                throw 'Independent fixture index changed'
            }
        } elseif ((Get-FileHash -LiteralPath (Join-Path $From '.git')).Hash -cne $linkedPointer) {
            throw 'Linked worktree pointer changed'
        }
        try { [IO.Directory]::Move($From,$To); break }
        catch [IO.IOException] {
            $code=$_.Exception.GetBaseException().HResult -band 0xffff
            if ($code -notin 32,33 -or $attempt -ge 24 -or (Test-Path -LiteralPath $To)) {throw}
            $report.SharingViolations++
            [Threading.Thread]::Sleep(80)
        }
    }
    if ((Test-Path -LiteralPath $From) -or ![IO.Directory]::Exists($To)) {throw 'Incomplete test rename'}
}
function New-FixtureRepo([string] $Path, [string] $Branch) {
    $null = Invoke-CheckoutGit @('-C',$Path,'init','--quiet','--template=','-b',$Branch)
    $null = Invoke-CheckoutGit @('-C',$Path,'config','--local','user.name','Private Worktrees')
    $null = Invoke-CheckoutGit @('-C',$Path,'config','--local','user.email','moves@example.invalid')
    $null = Invoke-CheckoutGit @('-C',$Path,'config','--local','core.autocrlf','false')
    Set-MoveStage $Path 'first'
    $null = Invoke-CheckoutGit @('-C',$Path,'commit','--quiet','-m',"seed $Branch")
}
function Set-MoveStage([string] $Path,[string] $Text) {
    [IO.File]::WriteAllText((Join-Path $Path 'tracked.txt'),$Text)
    $null = Invoke-CheckoutGit @('-C',$Path,'add','--','tracked.txt')
}
function Open-MoveComposer {
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick '已暂存'
    # The staged diff completes independently and adds a file action ahead
    # of Commit. Wait for the staged side before measuring the button.
    Wait-CheckoutCondition 'staged file and commit controls ready' {
        $frame = Read-MoveFrame
        $frame['取消暂存文件'] -and $frame['提交已暂存的修改']
    }
    Invoke-CheckoutClick '提交已暂存的修改'
    Wait-CheckoutCondition 'composer approved and commit field focused' {
        $frame = Read-MoveFrame
        $field = $frame['commit-message']
        $focus = $frame['text-input-ready']
        $field -and $focus -and $frame['run-action'] -and $frame['cancel-action'] -and
            2*[Math]::Abs($focus[0]-$field[0]) -lt $field[2] -and 2*[Math]::Abs($focus[1]-$field[1]) -lt $field[3]
    }
}
function Close-MoveTab {
    Invoke-CheckoutClick 'tab-1' -Secondary
    Invoke-CheckoutClick 'tab-close'
    Wait-CheckoutCondition 'closed only linked tab' { (Get-CheckoutRegion 'tab-0') -and !(Get-CheckoutRegion 'tab-1') }
}
function Open-MovePlan {
    Invoke-CheckoutStep 'tree-manager' 'trees-ready'
    Invoke-CheckoutClick 'hub-row-1'
    Wait-CheckoutCondition 'linked tree and move action painted together' {
        $frame = Read-MoveFrame
        $frame['tree-ready-1'] -and $frame['tree-move'] -and !$frame['plan-preview']
    }
    Invoke-CheckoutClick 'tree-move'
    # Move has a single field immediately left of Browse. The manager's
    # filter and other focused fields must not authorize path input.
    $sampled = @{Last=''}
    Wait-CheckoutCondition 'focused move path beside Browse and above Preview' {
        $frame = Read-MoveFrame
        $focus = $frame['text-input-ready']
        $browse = $frame['pick-path']
        $preview = $frame['plan-preview']
        if (!$focus -or !$browse -or !$preview -or !$frame['plan-cancel'] -or
            !$frame['tree-ready-1'] -or !$frame['tree-move-disabled'] -or $frame['suggest-tree-path']) {
            $sampled.Last=''
            return $false
        }
        $gap = ($browse[0]-$browse[2]/2) - ($focus[0]+$focus[2]/2)
        if ($gap -lt 0 -or $gap -gt $browse[3] -or [Math]::Abs($focus[1]-$browse[1]) -gt 2 -or
            $preview[1] -le $browse[1]) {
            $sampled.Last=''
            return $false
        }
        $position = ($focus + $browse + $preview) -join ','
        $stable = $sampled.Last -ceq $position
        $sampled.Last = $position
        return $stable
    }
    $probe.Text($destination)
}
function Get-MoveSession {
    [RevGroveProbe]::ReadShared($session) | ConvertFrom-Json -AsHashtable
}
function Stop-MoveProbe {
    # Fault paths can intentionally retain a sample draft. Dismiss the
    # private window's own warning without interacting with another desktop.
    try {
        if ($probe.Child -and !$probe.Child.HasExited -and $probe.RequestClose()) {
            $watch = [Diagnostics.Stopwatch]::StartNew()
            while (!$probe.Child.WaitForExit(100) -and $watch.Elapsed.TotalSeconds -lt 25) {
                if (Get-CheckoutRegion 'draft-quit') {
                    Invoke-CheckoutClick 'draft-quit'
                    $null = $probe.Child.WaitForExit(20000)
                    break
                }
            }
        }
        if ($probe.Child -and $probe.Child.HasExited) { $report.ExitCode = $probe.Child.ExitCode }
    } finally { Stop-CheckoutWindow }
}

try {
    New-FixtureRepo $repo 'main'
    $main = Invoke-CheckoutGit @('rev-parse','HEAD')
    $null = Invoke-CheckoutGit @('worktree','add','-q','-b','topic','--',$linked,'HEAD')
    $admin = Invoke-CheckoutGit @('-C',$linked,'rev-parse','--absolute-git-dir')
    Set-MoveStage $linked 'linked staged'
    $null = New-Item -ItemType Directory -Path $other
    New-FixtureRepo $other 'independent'
    $independent = Invoke-CheckoutGit @('-C',$other,'rev-parse','HEAD')
    Set-MoveStage $other 'independent staged'
    $independentIndex = (Get-FileHash -LiteralPath (Join-Path $other '.git\index')).Hash
    if ($Case -eq 'Occupied') {
        Move-FixtureDirectory $other $destination
        $catalog = @(
            @{ path=$repo; alias='Main'; verified_root=$true },
            @{ path=$linked; alias='Topic'; verified_root=$true },
            @{ path=$destination; alias='Independent'; verified_root=$true }
        )
        $space = @{ name='Move fixture'; repos=$catalog; tabs=@($repo,$linked,$destination); selected=0 }
        @{ schema=2; library=@{ current=0; spaces=@($space) } } | ConvertTo-Json -Depth 8 |
            Set-Content -LiteralPath $session -Encoding utf8NoBOM
        $launch = New-CheckoutProcess $exe
        $launch.Environment['REVGROVE_DATA_DIR'] = "$run\data"
        $launch.Environment['REVGROVE_UI_LAYOUT'] = $layout
        $launch.Environment['REVGROVE_TIMINGS'] = $events
        $launch.Environment['GIT_TRACE2_EVENT'] = $trace.Replace('\','/')
        $probe.Start($launch,'')
        Wait-CheckoutCondition 'private checkout opened' { (Get-CheckoutCount 'history-complete') -ge 1 }
        Wait-CheckoutCondition 'main tab and first diff ready' {
            $probe.Title.Contains('Main') -and (Get-CheckoutCount 'diff-ready') -ge 1 -and (Get-CheckoutRegion 'tab-2')
        }
        Invoke-CheckoutClick 'side-group-0'
        Invoke-CheckoutStep 'tab-2' 'history-complete'
        Wait-OccupiedDiff
        Invoke-CheckoutClick 'tab-0'
        Wait-CheckoutCondition 'main tab active before simulating an offline destination' {
            $probe.Title.Contains('Main') -and (Get-CheckoutRegion 'wt-1') -and (Get-CheckoutRegion 'commit-0')
        }
        Move-FixtureDirectory $destination $other
        Test-CheckoutValue ([IO.Directory]::Exists($destination)) 'False' 'previous destination tab is now offline'
    } else {
        Start-CheckoutWindow
        Invoke-CheckoutClick 'side-group-0'
    }
    Invoke-CheckoutStep 'wt-1' 'history-complete' -Double
    Open-MoveComposer
    Send-CheckoutFieldText 'commit-message' 'run-action' $subject
    Invoke-CheckoutClick 'cancel-action'
    Wait-CheckoutCondition 'draft editor closed before external checkpoint' {
        $frame = Read-MoveFrame
        $frame['提交已暂存的修改'] -and !$frame['commit-message'] -and !$frame['cancel-action']
    }
    # A real move requires a clean tree. A different, explicit test commit
    # leaves the unsubmitted application text in memory.
    $null = Invoke-CheckoutGit @('-C',$linked,'commit','-q','-m','external fixture checkpoint')
    $before = Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'status','--porcelain')) '' 'source is clean'
    Invoke-CheckoutClick 'tab-0'
    # Both tabs have a manager. The linked tab still shows the staged view
    # until the switch and the new sidebar layout have been painted.
    Wait-CheckoutCondition 'main history and expanded trees restored after checkpoint' {
        $frame = Read-MoveFrame
        $frame['tab-current-0'] -and $frame['commit-0'] -and
            $frame['wt-1'] -and $frame['tree-manager']
    }
    if ($Case -eq 'Saved') { Close-MoveTab }
    Open-MovePlan
    if ($Case -eq 'Occupied') {
        $offset = [RevGroveProbe]::ReadRecords($trace).Count
        Invoke-MoveAction 'plan-preview' 'plan-rejected'
        Test-OccupiedPreflight $offset
        Wait-CheckoutCondition 'no confirmation for a destination already bound to a tab' {
            $frame = Read-MoveFrame
            $frame['plan-cancel'] -and $frame['plan-preview'] -and !$frame['plan-confirm'] -and !$frame['text-input-ready']
        }
        Test-CheckoutValue (Get-CheckoutCount 'plan-confirmed') '0' 'no move confirmation was submitted'
        Test-CheckoutValue (Get-CheckoutCount 'write-error') '0' 'collision never attempted a failed write'
        Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'collision never launched a write'
        Test-CheckoutValue ([IO.Directory]::Exists($destination)) 'False' 'offline target name not reused'
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $before 'source remained in place'
        $space = (Get-MoveSession).library.spaces[0]
        Test-CheckoutValue $space.tabs.Count '3' 'all three tab records retained'
        Test-CheckoutValue $space.repos[2].alias 'Independent' 'unrelated alias retained'
        Invoke-CheckoutClick 'plan-cancel'
    } else {
        Invoke-MoveAction 'plan-preview' 'plan-ready'
        $prior = Get-CheckoutCount 'history-complete'
        Invoke-MoveAction 'plan-confirm' 'write-ok'
        Wait-CheckoutCondition 'checkout refreshed after operation' { (Get-CheckoutCount 'history-complete') -gt $prior }
        Test-CheckoutValue (Get-CheckoutCount 'worktree-move-bound') '1' 'one checked relocation'
        Test-CheckoutValue ([IO.Directory]::Exists($linked)) 'False' 'old checkout moved'
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$destination,'rev-parse','--absolute-git-dir')) $admin 'same linked admin'
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$destination,'rev-parse','HEAD')) $before 'move retained reviewed commit'
        if ($Case -eq 'Replaced') {
            $linkedPointer=(Get-FileHash -LiteralPath (Join-Path $destination '.git')).Hash
            Move-FixtureDirectory $destination $backup
            Move-FixtureDirectory $other $destination
            Invoke-CheckoutStep 'tab-1' 'checkout-unavailable'
            Wait-CheckoutCondition 'unrelated replacement has no history or Git actions' {
                (Get-CheckoutRegion 'tab-1') -and !(Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'action-menu')
            }
            Test-CheckoutValue (Invoke-CheckoutGit @('-C',$destination,'rev-parse','HEAD')) $independent 'replacement HEAD untouched'
            Test-CheckoutValue (Get-FileHash -LiteralPath (Join-Path $destination '.git\index')).Hash $independentIndex 'replacement index untouched'
            Test-CheckoutValue (Get-CheckoutCount 'write-ok') '1' 'no second write into replacement'
            Move-FixtureDirectory $destination $other
            Move-FixtureDirectory $backup $destination
            Set-MoveStage $destination 'after move'
            $count = Get-CheckoutCount 'history-complete'
            $probe.Key(116)
            Wait-CheckoutCondition 'restored owner accepted on refresh' {
                (Get-CheckoutCount 'history-complete') -gt $count -and (Get-CheckoutRegion 'action-menu')
            }
        } else {
            if ($Case -eq 'Closed') { Close-MoveTab }
            Set-MoveStage $destination 'after move'
            if ($Case -in 'Closed','Saved') {
                Invoke-CheckoutClick 'tab-0' -Secondary
                Invoke-CheckoutStep 'tab-reopen' 'history-complete'
            } else {
                Invoke-CheckoutStep 'tab-1' 'history-complete'
            }
        }
        Open-MoveComposer
        # Never type a new message. The only draft must be the source's.
        Invoke-MoveAction 'run-action' 'write-ok'
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$destination,'log','-1','--format=%s')) $subject 'original draft committed only in the verified checkout'
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$destination,'rev-parse','HEAD~1')) $before 'same topic ancestry'
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$destination,'branch','--show-current')) 'topic' 'same topic branch'
        Wait-CheckoutCondition 'one verified destination tab and no old path' {
            $space = (Get-MoveSession).library.spaces[0]
            $space.tabs.Count -eq 2 -and [IO.Path]::GetFullPath($space.tabs[1]) -eq $destination -and
                @($space.repos | Where-Object { [IO.Path]::GetFullPath($_.path) -eq $destination -and $_.verified_root }).Count -eq 1 -and
                @($space.repos | Where-Object { [IO.Path]::GetFullPath($_.path) -eq $linked }).Count -eq 0
        }
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$other,'rev-parse','HEAD')) $independent 'independent HEAD preserved'
    Test-CheckoutValue (Get-FileHash -LiteralPath (Join-Path $other '.git\index')).Hash $independentIndex 'independent index preserved'
    Test-CheckoutValue ([RevGroveProbe]::ReadShared($session).Contains($subject)) 'False' 'no draft persisted in settings'
    Test-CheckoutValue ([RevGroveProbe]::ReadShared($events).Contains($subject)) 'False' 'no draft in timing events'

    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $main 'main checkout remained unchanged'
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    Stop-MoveProbe
}
if (!$report.Passed) { throw "Failed move scenario $Case." }
Write-Host "PASS $Case $($report.Checks.Count) checks, $($report.Clicks.Count) clicks"
