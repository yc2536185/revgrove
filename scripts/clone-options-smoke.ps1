#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite clone-options -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds


$release = 'release/中文'
$source = Join-Path $sample '本地 remote.git'
$address = [Uri]::new($source).AbsoluteUri
if (!$address.StartsWith('file:///') -or !$address.Contains('%20')) { throw 'Expected an escaped local file URI.' }

function Open-FixtureClone([string] $Destination, [string] $Branch = '', [string] $Depth = '', [string] $Url = $address) {
    Invoke-CheckoutClick 'connect-clone'
    Wait-CheckoutCondition 'four visible clone inputs and independent options' {
        (Get-CheckoutRegion 'connect-url') -and (Get-CheckoutRegion 'connect-destination') -and
        (Get-CheckoutRegion 'clone-branch') -and (Get-CheckoutRegion 'clone-depth') -and
        (Get-CheckoutRegion 'clone-single') -and (Get-CheckoutRegion 'clone-no-tags')
    }
    # Follow the dialog's keyboard order. Enter must never start a write.
    $probe.Text($Url)
    $probe.Key(9)
    $probe.Text($Destination)
    $probe.Key(9)
    if ($Branch) { $probe.Text($Branch) }
    $probe.Key(9)
    if ($Depth) { $probe.Text($Depth) }
}

function Confirm-FixtureClone {
    $before = Get-CheckoutCount 'repository-open'
    Invoke-CheckoutStep 'connect-submit' 'clone-complete'
    Wait-CheckoutCondition 'clone opened as a new repository' {
        (Get-CheckoutCount 'repository-open') -gt $before -and !(Get-CheckoutRegion 'connect-submit')
    }
}

function Reject-FixtureClone([string] $Event = 'connect-failed') {
    $before = Get-CheckoutCount 'clone-complete'
    Invoke-CheckoutStep 'connect-submit' $Event
    Test-CheckoutValue (Get-CheckoutCount 'clone-complete') $before 'failed clone not opened'
    Invoke-CheckoutClick 'connect-cancel'
}

function Test-CloneGit([string] $Directory, [string[]] $Arguments, [string] $Expected, [string] $Label) {
    if (![IO.Path]::GetFullPath($Directory).StartsWith("$sample\")) { throw 'Invalid sample.' }
    Test-CheckoutValue (Invoke-CheckoutGit (@('-C',$Directory) + $Arguments)) $Expected $Label
}

try {
    $null = Invoke-CheckoutGit @('init','--quiet','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Clone Fixture')
    $null = Invoke-CheckoutGit @('config','--local','user.email','clone@example.invalid')
    $null = Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    foreach ($i in 1..6) {
        [IO.File]::WriteAllText((Join-Path $repo '内容.txt'), "revision $i")
        $null = Invoke-CheckoutGit @('add','--','内容.txt')
        $null = Invoke-CheckoutGit @('commit','--quiet','-m',"revision $i")
    }
    $releaseId = Invoke-CheckoutGit @('rev-parse','HEAD')
    $null = Invoke-CheckoutGit @('branch',$release)
    $null = Invoke-CheckoutGit @('branch','other','HEAD~2')
    $null = Invoke-CheckoutGit @('tag','release-tip')
    $null = Invoke-CheckoutGit @('tag','older','HEAD~4')
    $null = Invoke-CheckoutGit @('commit','--quiet','--allow-empty','-m','main only')
    $mainId = Invoke-CheckoutGit @('rev-parse','HEAD')
    $null = Invoke-CheckoutGit @('-C',$sample,'clone','--quiet','--bare','--no-local','--',$repo,$source)
    $originalRefs = Invoke-CheckoutGit @('-C',$source,'for-each-ref')
    Start-CheckoutWindow

    $blocked = Join-Path $sample 'blocked'
    $null = New-Item -ItemType Directory -Path $blocked
    [IO.File]::WriteAllText((Join-Path $blocked 'keep.txt'),'unchanged')
    Open-FixtureClone $blocked $release '1'
    Reject-FixtureClone
    Test-CheckoutValue ([IO.File]::ReadAllText((Join-Path $blocked 'keep.txt'))) 'unchanged' 'existing file retained'
    Test-CheckoutValue ([IO.Directory]::Exists((Join-Path $blocked '.git'))) 'False' 'nonempty destination stayed untouched'

    $invalid = Join-Path $sample 'invalid'
    Open-FixtureClone $invalid $release '0'
    Reject-FixtureClone 'connect-invalid'
    Open-FixtureClone $invalid '--upload-pack=invalid' '2'
    Reject-FixtureClone
    Open-FixtureClone $invalid $release '1' 'file://user:SECRET@localhost/not-a-source'
    Reject-FixtureClone
    Test-CheckoutValue ([IO.Directory]::Exists($invalid)) 'False' 'unsafe input rejected before destination creation'
    Test-CheckoutValue ([RevGroveProbe]::ReadShared($events).Contains('SECRET')) 'False' 'no credential in timings'
    Test-CheckoutValue ([RevGroveProbe]::ReadShared($layout).Contains('SECRET')) 'False' 'no credential in layout'
    $tagOnly = Join-Path $sample 'only a tag'
    Open-FixtureClone $tagOnly 'release-tip'
    Reject-FixtureClone
    Test-CheckoutValue ([IO.Directory]::Exists($tagOnly)) 'True' 'tag-only result not opened or automatically deleted'
    $missing = Join-Path $sample 'missing'
    Open-FixtureClone $missing 'missing-branch'
    Reject-FixtureClone
    Test-CheckoutValue ([IO.Directory]::Exists($missing)) 'True' 'missing branch retains destination'

    $shallow = Join-Path $sample '浅克隆'
    Open-FixtureClone $shallow $release '2'
    $probe.Key(13)
    Test-CheckoutValue ([IO.Directory]::Exists($shallow)) 'False' 'Enter did not start a clone'
    Invoke-CheckoutClick 'clone-single'
    Invoke-CheckoutClick 'clone-no-tags'
    Confirm-FixtureClone
    Test-CloneGit $shallow @('branch','--show-current') $release 'requested non-default branch'
    Test-CloneGit $shallow @('rev-parse','HEAD') $releaseId 'requested branch tip'
    Test-CloneGit $shallow @('rev-parse','--is-shallow-repository') 'true' 'real shallow repository'
    Test-CloneGit $shallow @('rev-list','--count','HEAD') '2' 'exact two-commit history'
    Test-CloneGit $shallow @('config','--get','remote.origin.fetch') ("+refs/heads/" + $release + ":refs/remotes/origin/" + $release) 'narrow remote fetch mapping'
    Test-CloneGit $shallow @('for-each-ref','--format=%(refname)','refs/remotes/origin/main','refs/remotes/origin/other','refs/tags') '' 'no other heads or tags'
    Test-CloneGit $shallow @('config','--get','remote.origin.tagOpt') '--no-tags' 'persistent tag setting'
    Test-CheckoutValue ([IO.File]::ReadAllText((Join-Path $shallow '内容.txt'))) 'revision 6' 'checked out requested branch files'

    $all = Join-Path $sample 'shallow all'
    Open-FixtureClone $all '' '1'
    Confirm-FixtureClone
    Test-CloneGit $all @('rev-parse','HEAD') $mainId 'blank branch follows default'
    Test-CloneGit $all @('rev-list','--count','HEAD') '1' 'one commit on default branch'
    Test-CloneGit $all @('rev-parse',"origin/$release") $releaseId 'unchecked single-branch keeps other heads'
    Test-CloneGit $all @('config','--get','remote.origin.fetch') '+refs/heads/*:refs/remotes/origin/*' 'full remote fetch mapping'
    Test-CloneGit $all @('tag','--list','release-tip') 'release-tip' 'reachable tag retained'

    $full = Join-Path $sample 'full'
    Open-FixtureClone $full
    Confirm-FixtureClone
    Test-CloneGit $full @('rev-parse','--is-shallow-repository') 'false' 'default remains full clone'
    Test-CloneGit $full @('rev-list','--count','HEAD') '7' 'all seven original commits'
    Test-CloneGit $full @('tag','--list','older') 'older' 'old tag present'

    $single = Join-Path $sample 'single default'
    Open-FixtureClone $single
    Invoke-CheckoutClick 'clone-single'
    Confirm-FixtureClone
    Test-CloneGit $single @('rev-parse','HEAD') $mainId 'single branch follows remote default'
    Test-CloneGit $single @('rev-list','--count','HEAD') '7' 'single branch alone does not truncate history'
    Test-CloneGit $single @('config','--get','remote.origin.fetch') '+refs/heads/main:refs/remotes/origin/main' 'default head-only mapping'
    Test-CloneGit $single @('tag','--list','older') 'older' 'tags preserved when only single branch is selected'

    $bare = Join-Path $sample 'bare.git'
    Open-FixtureClone $bare $release '3'
    Invoke-CheckoutClick '裸仓库'
    Invoke-CheckoutClick 'clone-no-tags'
    Invoke-CheckoutClick 'clone-single'
    Confirm-FixtureClone
    Test-CloneGit $bare @('rev-parse','--is-bare-repository') 'true' 'bare repository'
    Test-CloneGit $bare @('rev-list','--count','HEAD') '3' 'three commits in bare repository'
    Test-CloneGit $bare @('for-each-ref','--format=%(refname)') "refs/heads/$release" 'single bare local head and no tags'
    Test-CloneGit $bare @('config','--get','remote.origin.tagOpt') '--no-tags' 'bare repository also retains the tag option'
    Test-CheckoutValue ([IO.File]::Exists((Join-Path $bare '内容.txt'))) 'False' 'no worktree in bare clone'
    Test-CheckoutValue (Get-CheckoutCount 'clone-complete') '5' 'exactly five clones opened'
    Test-CloneGit $source @('for-each-ref') $originalRefs 'source refs unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain')) '' 'seed is clean'
    Restart-CheckoutReadOnly
    Wait-CheckoutCondition 'clone command absent in read-only mode' { (Get-CheckoutRegion 'open') -and !(Get-CheckoutRegion 'connect-clone') }
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Clone options window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks and $($report.Clicks.Count) clicks for local file URI clones."
