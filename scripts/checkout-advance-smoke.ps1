#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 70
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite checkout-advance -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

function Open-LocalSwitch([string] $Branch) {
    Open-CheckoutBranch "refs/heads/$Branch"
    Invoke-CheckoutStep 'ref-switch' 'plan-ready'
}
function Get-AdvanceRecovery {
    return Invoke-CheckoutGit @('for-each-ref','--format=%(refname)','refs/heads/revgrove/recovery/')
}
function Test-AdvanceBaseline([string] $Why) {
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--show-current')) 'main' "$Why retained current branch"
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $original "$Why retained current HEAD"
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/heads/topic')) $base "$Why retained target tip"
    Test-CheckoutValue (Get-AdvanceRecovery) '' "$Why created no recovery ref"
}
try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Fast-forward Test')
    $null=Invoke-CheckoutGit @('config','--local','user.email','advance@example.invalid')
    $tracked=Join-Path $repo 'tracked'
    $generated=Join-Path $repo 'generated'
    [IO.File]::WriteAllText($tracked,'base')
    [IO.File]::WriteAllText("$repo\.gitignore",'generated' + [char]10)
    $null=Invoke-CheckoutGit @('add','--all')
    $null=Invoke-CheckoutGit @('commit','--quiet','-m','initial')
    $base=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('branch','topic')
    $null=Invoke-CheckoutGit @('switch','--quiet','-c','upstream-source')
    [IO.File]::WriteAllText($tracked,'upstream changes')
    [IO.File]::WriteAllText($generated,'tracked on upstream')
    $null=Invoke-CheckoutGit @('add','--','tracked')
    $null=Invoke-CheckoutGit @('add','--force','--','generated')
    $null=Invoke-CheckoutGit @('commit','--quiet','-m','upstream changes')
    $tip=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('switch','--quiet','main')
    [IO.File]::WriteAllText("$repo\only-main",'only on main')
    $null=Invoke-CheckoutGit @('add','--','only-main')
    $null=Invoke-CheckoutGit @('commit','--quiet','-m','main changes')
    $original=Invoke-CheckoutGit @('rev-parse','HEAD')
    $null=Invoke-CheckoutGit @('branch','diverged')
    $remote='refs/remotes/origin/team/中文'
    $null=Invoke-CheckoutGit @('remote','add','origin',"$sample\offline")
    $null=Invoke-CheckoutGit @('update-ref',$remote,$tip)
    foreach ($branch in 'topic','diverged') {
        $null=Invoke-CheckoutGit @('branch','--set-upstream-to=origin/team/中文',$branch)
    }
    $config=(Get-FileHash -LiteralPath "$repo\.git\config").Hash
    Start-CheckoutWindow
    $probe.Resize(1330,960)

    Open-LocalSwitch 'topic'
    Invoke-CheckoutStep 'checkout-advance' 'plan-ready'
    Invoke-CheckoutStep 'checkout-ordinary' 'plan-ready'
    Invoke-CheckoutClick 'plan-cancel'
    Test-AdvanceBaseline 'canceling a combined preview'
    Open-LocalSwitch 'diverged'
    Invoke-CheckoutStep 'checkout-advance' 'plan-rejected'
    Wait-CheckoutCondition 'divergence cannot be confirmed' { (Get-CheckoutRegion 'checkout-ordinary') -and !(Get-CheckoutRegion 'plan-confirm') }
    Invoke-CheckoutClick 'plan-cancel'
    Test-AdvanceBaseline 'divergence'

    Open-LocalSwitch 'topic'
    Invoke-CheckoutStep 'checkout-advance' 'plan-ready'
    Test-AdvanceBaseline 'successful preview alone'
    [IO.File]::WriteAllText($generated,'local build output')
    Confirm-Checkout 'write-error'
    Test-CheckoutValue ([IO.File]::ReadAllText($generated)) 'local build output' 'late ignored file protected before checkout'
    Test-AdvanceBaseline 'ignored path collision'
    Remove-Item -LiteralPath $generated
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    $null=Invoke-CheckoutGit @('update-ref',$remote,$base,$tip)
    Confirm-Checkout 'write-error'
    Test-AdvanceBaseline 'moved upstream'
    $null=Invoke-CheckoutGit @('update-ref',$remote,$tip,$base)
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    $null=Invoke-CheckoutGit @('worktree','add','--quiet','--',$linked,'topic')
    Confirm-Checkout 'write-error'
    Test-AdvanceBaseline 'late linked owner'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $base 'linked checkout not advanced'
    $null=Invoke-CheckoutGit @('worktree','remove','--',$linked)
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout

    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--show-current')) 'topic' 'switched to target branch'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $tip 'advanced to reviewed commit'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','--symbolic-full-name','@{u}')) $remote 'exact upstream preserved'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/heads/main')) $original 'original branch untouched'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','ORIG_HEAD')) $base 'orig_head saved pre-advance commit'
    $recovery=Get-AdvanceRecovery
    if ($recovery -notmatch '^refs/heads/revgrove/recovery/checkout-[0-9]+$') { throw "Unexpected recovery ref $recovery" }
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',$recovery)) $base 'durable local recovery branch'
    Test-CheckoutValue ([IO.File]::ReadAllText($tracked)) 'upstream changes' 'new upstream bytes'
    Test-CheckoutValue ([IO.File]::ReadAllText($generated)) 'tracked on upstream' 'new upstream file'
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain')) '' 'clean worktree and index'
    Test-CheckoutValue (Invoke-CheckoutGit @('stash','list')) '' 'no automatic stash'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$repo\.git\config").Hash $config 'no settings or permissions changed'
    Open-LocalSwitch 'main'
    Wait-CheckoutCondition 'ordinary branch has no advance action' { (Get-CheckoutRegion 'plan-confirm') -and !(Get-CheckoutRegion 'checkout-advance') }
    Confirm-Checkout
    Open-LocalSwitch 'topic'
    Wait-CheckoutCondition 'up-to-date branch has no advance action' { (Get-CheckoutRegion 'plan-confirm') -and !(Get-CheckoutRegion 'checkout-advance') }
    Invoke-CheckoutClick 'plan-cancel'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '2' 'only combined and ordinary switches succeeded'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '3' 'three late changes rejected'
    Restart-CheckoutReadOnly
    Open-CheckoutBranch 'refs/heads/topic'
    Wait-CheckoutCondition 'read-only branch view offers no checkout writes' {
        (Get-CheckoutRegion 'ref-jump') -and !(Get-CheckoutRegion 'ref-switch') -and !(Get-CheckoutRegion 'checkout-advance')
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $original 'read-only session retained original checkout'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Fast-forward checkout window did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks for ordinary and reviewed fast-forward checkouts."
