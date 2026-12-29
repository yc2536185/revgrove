#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 75
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite gitflow -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

# Exercise only disposable local branches. No git-flow plugin or server.
function Open-FlowPage([switch] $FromBranch) {
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    if ($FromBranch) { Invoke-CheckoutStep 'branch-flow' 'gitflow-ready' }
    else { Invoke-CheckoutStep 'hub-flow' 'gitflow-ready' }
}
function Get-FlowRef([string] $Ref) {
    return Invoke-CheckoutGit @('rev-parse','--verify',$Ref)
}
function New-FlowTask([string] $Kind, [string] $Name) {
    Open-FlowPage
    Invoke-CheckoutClick "flow-$Kind"
    Wait-CheckoutCondition 'short-name field visible' { Get-CheckoutRegion 'flow-field-0' }
    $probe.Text($Name)
    Invoke-CheckoutStep 'flow-preview' 'plan-ready'
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list',"$Kind/$Name")) '' 'start preview did not create the task branch'
}
function Save-FlowCommit([string] $Text) {
    [IO.File]::WriteAllText($file,$Text)
    $null = Invoke-CheckoutGit @('commit','--quiet','-am',$Text)
    Invoke-CheckoutStep 'refresh' 'history-complete'
    Wait-CheckoutCondition 'newest commit in the history' { Get-CheckoutRegion 'commit-0' }
}
function Test-FlowBranch([string] $Name, [string] $Id) {
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--show-current')) $Name "still on $Name"
    Test-CheckoutValue (Get-FlowRef "refs/heads/$Name") $Id "source branch $Name retained"
    Test-CheckoutValue (Invoke-CheckoutGit @('for-each-ref','--format=%(upstream)',"refs/heads/$Name")) '' "no upstream for $Name"
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain')) '' 'worktree and index clean'
}
try {
    $null = Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Git Flow Test')
    $null = Invoke-CheckoutGit @('config','--local','user.email','flow@example.invalid')
    $file = Join-Path $repo 'tracked'
    [IO.File]::WriteAllText($file,'base')
    $null = Invoke-CheckoutGit @('add','--','tracked')
    $null = Invoke-CheckoutGit @('commit','--quiet','-m','initial')
    $base = Get-FlowRef 'HEAD'
    $null = Invoke-CheckoutGit @('remote','add','origin',"$sample\offline")
    $null = Invoke-CheckoutGit @('update-ref','refs/remotes/origin/main',$base)
    $config = Join-Path $repo '.git\config'
    $before = (Get-FileHash -LiteralPath $config).Hash
    Start-CheckoutWindow
    $probe.Resize(1330,960)
    Open-FlowPage -FromBranch
    Invoke-CheckoutClick 'flow-setup'
    Wait-CheckoutCondition 'six local settings available' { Get-CheckoutRegion 'flow-field-5' }
    foreach ($i in 1..5) { $probe.Key(9) }
    $probe.Text('v')
    Invoke-CheckoutStep 'flow-preview' 'plan-ready'
    Test-CheckoutValue (Get-FileHash -LiteralPath $config).Hash $before 'configuration preview was read-only'
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list','develop')) '' 'development branch still absent'
    Confirm-Checkout
    Test-FlowBranch 'main' $base
    Test-CheckoutValue (Get-FlowRef 'refs/heads/develop') $base 'development created at production'
    foreach ($pair in @(@('branch.master','main'),@('branch.develop','develop'),@('prefix.feature','feature/'),
        @('prefix.release','release/'),@('prefix.hotfix','hotfix/'),@('prefix.versiontag','v'))) {
        Test-CheckoutValue (Invoke-CheckoutGit @('config','--local',"gitflow.$($pair[0])")) $pair[1] "saved local $($pair[0])"
    }
    New-FlowTask 'feature' '审阅'
    [IO.File]::WriteAllText($file,'late external edit')
    Confirm-Checkout 'write-error'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'late external edit' 'late edit left in place'
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list','feature/审阅')) '' 'stale preview could not create a branch'
    [IO.File]::WriteAllText($file,'base')
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout
    Test-FlowBranch 'feature/审阅' $base
    Save-FlowCommit 'feature change'
    $feature = Get-FlowRef 'HEAD'
    Open-FlowPage
    Invoke-CheckoutStep 'flow-finish' 'plan-ready'
    $null = Invoke-CheckoutGit @('worktree','add','--quiet','--',$linked,'develop')
    Confirm-Checkout 'write-error'
    Test-CheckoutValue (Get-FlowRef 'refs/heads/develop') $base 'linked owner stopped finish'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'branch','--show-current')) 'develop' 'sibling stayed on develop'
    $null = Invoke-CheckoutGit @('worktree','remove','--',$linked)
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout
    Test-FlowBranch 'feature/审阅' $feature
    Test-CheckoutValue (Get-FlowRef 'refs/heads/main') $base 'feature finish did not move production'
    Test-CheckoutValue (Get-FlowRef 'refs/heads/develop') $feature 'feature advanced development'
    Test-CheckoutValue (Invoke-CheckoutGit @('tag','--list')) '' 'feature did not add a tag'

    foreach ($step in @(@('release','1.0','develop'),@('hotfix','1.1','main'))) {
        $kind = $step[0]
        $version = $step[1]
        $from = Get-FlowRef "refs/heads/$($step[2])"
        New-FlowTask $kind $version
        Confirm-Checkout
        Test-FlowBranch "$kind/$version" $from
        Save-FlowCommit "$kind validation"
        $tip = Get-FlowRef 'HEAD'
        $oldMain = Get-FlowRef 'refs/heads/main'
        Open-FlowPage
        Invoke-CheckoutStep 'flow-finish' 'plan-ready'
        Test-CheckoutValue (Invoke-CheckoutGit @('tag','--list',"v$version")) '' 'finish preview did not tag'
        Test-CheckoutValue (Get-FlowRef 'refs/heads/main') $oldMain 'production unchanged before confirmation'
        Confirm-Checkout
        Test-FlowBranch "$kind/$version" $tip
        Test-CheckoutValue (Get-FlowRef 'refs/heads/main') $tip 'production fast-forwarded'
        Test-CheckoutValue (Get-FlowRef 'refs/heads/develop') $tip 'development fast-forwarded'
        Test-CheckoutValue (Get-FlowRef "refs/tags/v$version") $tip 'local lightweight tag'
    }
    Test-CheckoutValue (Get-FlowRef 'refs/remotes/origin/main') $base 'offline remote-tracking ref untouched'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '7' 'only the seven approved operations wrote'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '2' 'both stale approvals rejected'
    $final = (Get-FileHash -LiteralPath $config).Hash
    Restart-CheckoutReadOnly
    Open-FlowPage
    Wait-CheckoutCondition 'read-only settings without write actions' {
        (Get-CheckoutCount 'gitflow-ready') -ge 1 -and (Get-CheckoutRegion 'hub-flow') -and !(Get-CheckoutRegion 'hub-filter') -and
            !(Get-CheckoutRegion 'flow-setup') -and !(Get-CheckoutRegion 'flow-feature') -and !(Get-CheckoutRegion 'flow-finish')
    }
    Test-CheckoutValue (Get-FileHash -LiteralPath $config).Hash $final 'read-only session preserved the local config'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'no read-only writes'
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Git Flow window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks, all classic branch types, local-only fast-forward finishes and read-only launch."
