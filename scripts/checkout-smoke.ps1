#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

function Invoke-CheckoutPreview([string] $Expected='plan-ready') {
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    Invoke-CheckoutClick 'plan-preview'
    Wait-CheckoutCondition "plan-preview -> $Expected" {
        $log=[RevGroveProbe]::ReadRecords($events)
        for ($i=$offset; $i -lt $log.Count; $i++) {
            $step=($log[$i] -split [char]9)[-1]
            if ($step -ceq $Expected) {return $true}
            if ($step -cin 'plan-ready','plan-rejected','write-ok','write-error') {
                throw "Unexpected $step while waiting for $Expected. Inspect $run"
            }
        }
        return $false
    }
}

function Test-CheckoutState([string] $Branch, [string] $Head, [string] $Bytes) {
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--show-current')) $Branch 'checked-out branch'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $Head 'checked-out commit'
    Test-CheckoutValue ([IO.File]::ReadAllText($tracked)) $Bytes 'checked-out bytes'
    Test-CheckoutValue (Invoke-CheckoutGit @('cat-file','blob',':local')) 'staged' 'staged edit preserved'
    Test-CheckoutValue ([IO.File]::ReadAllText($local)) 'working' 'unstaged edit preserved'
    Test-CheckoutValue ([IO.File]::ReadAllText($extra)) 'untracked' 'untracked file preserved'
}

function Confirm-CheckoutAcrossWatch {
    # Move only the disposable HEAD's file timestamp after the worker has
    # switched and verified it. The bytes and branch remain exactly as Git
    # left them. This induces a real native Full event during the first read.
    $before=Get-CheckoutCount 'history-complete'
    $writes=Get-CheckoutCount 'write-ok'
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    Invoke-CheckoutClick 'plan-confirm'
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    while ((Get-CheckoutCount 'checkout-refresh') -eq 0) {
        if ($probe.Clock.Elapsed.TotalSeconds -gt $deadline) {throw 'No post-write refresh to observe'}
        [Threading.Thread]::Sleep(5)
    }
    $headPath=Join-Path $repo '.git\HEAD'
    $bytes=[IO.File]::ReadAllText($headPath)
    [IO.File]::SetLastWriteTimeUtc($headPath,[IO.File]::GetLastWriteTimeUtc($headPath).AddSeconds(-2))
    Wait-CheckoutCondition 'active watcher reload completed and new frame is ready' {
        (Get-CheckoutCount 'checkout-refresh-watch') -ge 1 -and (Get-CheckoutCount 'checkout-ready') -eq 1
    }
    $eventsAfter=@([RevGroveProbe]::ReadRecords($events) | Select-Object -Skip $offset |
        ForEach-Object { ($_ -split [char]9)[-1] })
    $watch=[Array]::LastIndexOf($eventsAfter,'checkout-refresh-watch')
    $ready=[Array]::IndexOf($eventsAfter,'checkout-ready')
    if ($watch -lt 0 -or $ready -le $watch) {throw 'Ready must describe the last automatic reload'}
    foreach ($event in 'repository-open','checkout-view-history','history-complete','checkout-view-status','checkout-view-refs') {
        $position=[Array]::LastIndexOf($eventsAfter,$event)
        if ($position -le $watch -or $position -ge $ready) {throw "$event did not belong to the last accepted frame"}
        $report.Checks.Add("fresh $event after the watcher reload")
    }
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') ($writes+1) 'one confirmed switch despite a watcher update'
    Test-CheckoutValue ((Get-CheckoutCount 'history-complete') -gt $before) $true 'confirmed operation refreshed history'
    Test-CheckoutValue (Get-CheckoutCount 'checkout-refresh-stale') 0 'same visit did not lose its ready acknowledgement'
    Test-CheckoutValue ([IO.File]::ReadAllText($headPath)) $bytes 'watch event kept the newly written HEAD bytes'
}

try {
    $null = Invoke-CheckoutGit @('init','--template=','-q','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Checkout Test')
    $null = Invoke-CheckoutGit @('config','--local','user.email','checkout@example.invalid')
    $tracked = Join-Path $repo 'tracked'
    $local = Join-Path $repo 'local'
    $extra = Join-Path $repo '中文 [1].txt'
    [IO.File]::WriteAllText($tracked,'base')
    [IO.File]::WriteAllText($local,'original')
    $null = Invoke-CheckoutGit @('add','--','tracked','local')
    $null = Invoke-CheckoutGit @('commit','-q','-m','initial')
    $base = Invoke-CheckoutGit @('rev-parse','HEAD')
    $null = Invoke-CheckoutGit @('tag','-a','-m','saved base','sample')
    $null = Invoke-CheckoutGit @('switch','-q','-c','topic')
    [IO.File]::WriteAllText($tracked,'other')
    $null = Invoke-CheckoutGit @('commit','-q','-am','topic')
    $target = Invoke-CheckoutGit @('rev-parse','HEAD')
    $null = Invoke-CheckoutGit @('switch','-q','main')
    $null = Invoke-CheckoutGit @('worktree','add','--quiet','-b','occupied','--',$linked,$base)
    $remote = 'refs/remotes/origin/feature/中文'
    $null = Invoke-CheckoutGit @('remote','add','origin',"$sample\offline")
    $null = Invoke-CheckoutGit @('update-ref',$remote,$target)
    [IO.File]::WriteAllText($local,'staged')
    $null = Invoke-CheckoutGit @('add','--','local')
    [IO.File]::WriteAllText($local,'working')
    [IO.File]::WriteAllText($extra,'untracked')
    Start-CheckoutWindow

    Open-CheckoutBranch 'refs/heads/occupied'
    Wait-CheckoutCondition 'linked checkout opens separately' {
        (Get-CheckoutRegion 'open-occupied') -and !(Get-CheckoutRegion 'ref-switch')
    }
    Invoke-CheckoutClick 'close-hub'

    # A double click on a dirty checkout must first offer a real, cancellable
    # review. A conflicting file is refused before any switch can start.
    $names=Invoke-CheckoutGit @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/remotes','refs/tags')
    $topic=[Array]::IndexOf(($names -split '\r?\n'),'refs/heads/topic')
    if ($topic -lt 0) { throw 'Missing fixture ref topic' }
    Invoke-CheckoutClick 'side-group-1'
    Invoke-CheckoutStep "ref-$topic" 'checkout-preview' -Double
    Wait-CheckoutCondition 'dirty double click needs explicit approval' {
        (Get-CheckoutRegion 'checkout-keep-local') -and
        (Get-CheckoutRegion 'plan-confirm') -and (Get-CheckoutRegion 'plan-cancel')
    }
    Test-CheckoutState 'main' $base 'base'
    Invoke-CheckoutClick 'plan-cancel'
    [IO.File]::WriteAllText($tracked,'conflict')
    Invoke-CheckoutStep "ref-$topic" 'checkout-rejected' -Double
    Wait-CheckoutCondition 'overlap refused before a switch' {
        (Get-CheckoutRegion 'plan-cancel') -and !(Get-CheckoutRegion 'plan-confirm')
    }
    Test-CheckoutState 'main' $base 'conflict'
    Test-CheckoutValue (Get-CheckoutCount 'checkout-switching') 0 'no Git switch during review or refusal'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no implicit writes'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') 0 'no write attempted for a conflicting path'
    Invoke-CheckoutClick 'plan-cancel'
    [IO.File]::WriteAllText($tracked,'base')

    # Review and cancel, then simulate a conflicting edit after the next preview.
    Open-CheckoutBranch 'refs/heads/topic'
    Invoke-CheckoutStep 'ref-switch' 'plan-ready'
    Wait-CheckoutCondition 'explicit confirmation required' { Get-CheckoutRegion 'plan-confirm' }
    $probe.Key(27)
    Wait-CheckoutCondition 'escape dismissed the preview' { !(Get-CheckoutRegion 'plan-confirm') }
    Test-CheckoutState 'main' $base 'base'
    Open-CheckoutBranch 'refs/heads/topic'
    Invoke-CheckoutStep 'ref-switch' 'plan-ready'
    [IO.File]::WriteAllText($tracked,'edit')
    Confirm-Checkout 'write-error'
    Test-CheckoutState 'main' $base 'edit'
    [IO.File]::WriteAllText($tracked,'base')
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-CheckoutAcrossWatch
    Test-CheckoutState 'topic' $target 'other'

    # The manual action uses the same preview as the branch manager.
    Wait-CheckoutCondition 'previous preview dismissed before opening the action menu' {
        $f=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $f.Contains('action-menu') -and !$f.Contains('plan-cancel') -and !$f.Contains('close-hub')
    }
    Invoke-CheckoutClick 'action-menu'
    Invoke-CheckoutClick '切换本地分支'
    Send-CheckoutFieldText 'plan-field-0' 'plan-preview' 'main'
    Invoke-CheckoutPreview
    Confirm-Checkout
    Wait-CheckoutCondition 'manual branch refreshed to an interactive view' { (Get-CheckoutCount 'checkout-ready') -eq 2 }
    Test-CheckoutState 'main' $base 'base'

    Open-CheckoutBranch $remote
    Invoke-CheckoutClick 'ref-track'
    Invoke-CheckoutClick 'checkout-create'
    Invoke-CheckoutPreview
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list','feature/中文')) '' 'preview did not create a branch'
    $null = Invoke-CheckoutGit @('remote','set-url','origin',"$sample\another offline location")
    Confirm-Checkout 'write-error'
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list','feature/中文')) '' 'stale remote config blocked creation'
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/heads/feature/中文')) $target 'default tracking branch name'
    Test-CheckoutValue (Invoke-CheckoutGit @('config','branch.feature/中文.remote')) 'origin' 'local tracking remote'
    Test-CheckoutValue (Invoke-CheckoutGit @('config','branch.feature/中文.merge')) 'refs/heads/feature/中文' 'tracking source branch'
    Test-CheckoutState 'main' $base 'base'

    # The default name is now taken. Editing it must preserve the chosen upstream.
    Open-CheckoutBranch $remote
    Invoke-CheckoutClick 'ref-track'
    Invoke-CheckoutPreview 'plan-rejected'
    Invoke-CheckoutClick 'checkout-switch'
    Send-CheckoutFieldText 'plan-field-0' 'plan-preview' '-副本'
    Invoke-CheckoutPreview
    Confirm-Checkout
    Test-CheckoutState 'feature/中文-副本' $target 'other'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','--symbolic-full-name','@{u}')) $remote 'upstream after switching'

    # An annotated tag resolves to its commit. Its child is the top history row.
    Invoke-CheckoutStep 'manage-tags' 'refs-ready'
    Invoke-CheckoutStep 'ref-detach' 'plan-ready'
    Confirm-Checkout
    Test-CheckoutState '' $base 'base'
    Invoke-CheckoutClick 'history'
    Invoke-CheckoutClick 'commit-0' -Secondary
    Invoke-CheckoutStep 'commit-detach' 'plan-ready'
    Confirm-Checkout
    Test-CheckoutState '' $target 'other'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/heads/main')) $base 'main has not moved'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/heads/topic')) $target 'topic has not moved'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'branch','--show-current')) 'occupied' 'sibling still checked out'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'status','--porcelain')) '' 'sibling still clean'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '6' 'six approved operations'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '2' 'only stale plans failed'
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Checkout window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks."
