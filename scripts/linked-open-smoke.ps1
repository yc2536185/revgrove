#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite linked-open -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds


$saved = Join-Path $sample 'real checkout'
$other = Join-Path $sample 'replacement'
$profile = Join-Path $run 'data\session.json'
function Move-LinkedSample([string] $From,[string] $To) {
    foreach ($path in $From,$To) {
        if ($path -cnotin @($linked,$saved,$other) -or
            [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($path)) -cne [IO.Path]::GetFullPath($sample)) {
            throw 'Invalid checkout fixture path.'
        }
    }
    [IO.Directory]::Move($From,$To)
}
function Test-NoExtraTab {
    $session = [RevGroveProbe]::ReadShared($profile) | ConvertFrom-Json -AsHashtable
    $space = $session.library.spaces[0]
    Test-CheckoutValue $space.tabs.Count '1' 'no replacement tab'
    Test-CheckoutValue $space.repos.Count '1' 'no replacement entry'
    Test-CheckoutValue ([IO.Path]::GetFullPath($space.tabs[0])) $repo 'source tab retained'
}
function Get-OutlineIndex([string] $Branch) {
    $names = Invoke-CheckoutGit @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/remotes','refs/tags')
    $i = [Array]::IndexOf(($names -split '\r?\n'),"refs/heads/$Branch")
    if ($i -lt 0) {throw 'Expected fixture branch is absent.'}
    return $i
}
function Test-SideFilter([string] $Term,[string] $Expected) {
    Invoke-CheckoutClick 'side-filter'
    $probe.Text($Term)
    Wait-CheckoutCondition 'filtered worktree is the first match' {
        (Get-CheckoutRegion 'side-clear') -and (Get-CheckoutRegion 'wt-1') -and !(Get-CheckoutRegion 'wt-0')
    }
    $count = Get-CheckoutCount $Expected
    $probe.Key(13)
    Wait-CheckoutCondition "Enter validates the association ($Expected)" { (Get-CheckoutCount $Expected) -gt $count }
}

try {
    $null = Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Tree Navigation')
    $null = Invoke-CheckoutGit @('config','--local','user.email','navigation@example.invalid')
    [IO.File]::WriteAllText((Join-Path $repo 'test.txt'),'seed')
    $null = Invoke-CheckoutGit @('add','--','test.txt')
    $null = Invoke-CheckoutGit @('commit','--quiet','-m','base')
    $null = Invoke-CheckoutGit @('worktree','add','-q','-b','topic','--',$linked,'HEAD')
    $null = Invoke-CheckoutGit @('worktree','lock','--reason','fixture','--',$linked)
    $null = Invoke-CheckoutGit @('-C',$sample,'clone','--quiet','--no-local','--no-recurse-submodules','--branch','topic','--',$repo,$other)
    $head = Invoke-CheckoutGit @('rev-parse','HEAD')
    $index = (Get-FileHash -LiteralPath (Join-Path $other '.git\index')).Hash
    $topic = Get-OutlineIndex 'topic'
    Start-CheckoutWindow
    Invoke-CheckoutClick 'side-group-0'
    Invoke-CheckoutClick 'side-group-1'
    Wait-CheckoutCondition 'the sidebar offers the registered checkout' {
        (Get-CheckoutRegion 'wt-1') -and (Get-CheckoutRegion "open-linked-$topic")
    }
    Move-LinkedSample $linked $saved
    Move-LinkedSample $other $linked
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $head 'substitute has the same tip'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'branch','--show-current')) 'topic' 'substitute has the same branch name'

    Invoke-CheckoutStep 'wt-1' 'worktree-open-rejected' -Double
    Test-NoExtraTab
    Invoke-CheckoutStep "open-linked-$topic" 'worktree-open-rejected'
    Test-NoExtraTab
    Test-SideFilter 'topic' 'worktree-open-rejected'
    Test-NoExtraTab
    Invoke-CheckoutClick 'side-clear'
    Wait-CheckoutCondition 'the unfiltered references are visible again' {
        (Get-CheckoutRegion "ref-$topic") -and (Get-CheckoutRegion 'wt-0')
    }
    $count = Get-CheckoutCount 'worktree-open-rejected'
    $box = Get-CheckoutRegion "ref-$topic"
    $probe.Click($box[0],$box[1],$false)
    [Threading.Thread]::Sleep(55)
    $probe.Click($box[0],$box[1],$false)
    $report.Clicks.Add("ref-$topic twice")
    Wait-CheckoutCondition 'double click also rejects the independent clone' { (Get-CheckoutCount 'worktree-open-rejected') -gt $count }
    Test-NoExtraTab
    Test-CheckoutValue (Get-FileHash -LiteralPath (Join-Path $linked '.git\index')).Hash $index 'replacement index untouched'

    Move-LinkedSample $linked $other
    Move-LinkedSample $saved $linked
    $null = Invoke-CheckoutGit @('-C',$linked,'switch','-q','-c','z-next')
    $next = Get-OutlineIndex 'z-next'
    $prior = Get-CheckoutCount 'history-complete'
    $probe.Key(116)
    Wait-CheckoutCondition 'refresh reflects the branch switched externally' {
        (Get-CheckoutCount 'history-complete') -gt $prior -and
            (Get-CheckoutRegion "open-linked-$next") -and !(Get-CheckoutRegion "open-linked-$topic")
    }
    $prior = Get-CheckoutCount 'history-complete'
    Invoke-CheckoutStep "open-linked-$next" 'worktree-open-verified'
    Wait-CheckoutCondition 'only verified sibling activated' {
        (Get-CheckoutCount 'history-complete') -gt $prior -and (Get-CheckoutRegion 'tab-1') -and !(Get-CheckoutRegion 'tab-2')
    }
    $space = ([RevGroveProbe]::ReadShared($profile) | ConvertFrom-Json -AsHashtable).library.spaces[0]
    Test-CheckoutValue ([IO.Path]::GetFullPath($space.tabs[1])) $linked 'actual registered root'
    Test-CheckoutValue $space.repos[1].verified_root 'True' 'verified sibling recorded as an exact root'
    Invoke-CheckoutClick 'tab-0'
    Test-SideFilter 'z-next' 'worktree-open-verified'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'branch','--show-current')) 'z-next' 'the new branch remains selected'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$other,'rev-parse','HEAD')) $head 'replacement HEAD untouched'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'main HEAD untouched'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'no Git mutation from navigation'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Linked checkout navigation did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) control interactions for associated checkout navigation."
