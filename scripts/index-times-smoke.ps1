#Requires -Version 7.2
# Pin all file times inside a disposable directory. The result must not
# depend on whether any command crossed a wall-clock second while running.
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=60,
    [switch]$Existing
)
. "$PSScriptRoot\checkout-probe.ps1" -Suite index-flags -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

function Get-TestFlags([string]$Path) {
    (Invoke-CheckoutGit @('ls-files','-v','-z','--',$Path)).Substring(0,1)
}
function Read-Changes {
    $raw=Invoke-CheckoutGit @('status','--porcelain=v1','--untracked-files=all','-z')
    @($raw.Split([char]0,[StringSplitOptions]::RemoveEmptyEntries)|Sort-Object -CaseSensitive) -join '|'
}
try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Index clock')
    $null=Invoke-CheckoutGit @('config','--local','user.email','clock@example.invalid')
    $name='a [1] 目标.txt'
    $sibling='b 未选择.txt'
    $first=Join-Path $repo $name
    $second=Join-Path $repo $sibling
    $origin=[DateTimeOffset]::FromUnixTimeSeconds([DateTimeOffset]::UtcNow.ToUnixTimeSeconds()-30).UtcDateTime
    foreach ($p in $first,$second) {
        [IO.File]::WriteAllText($p,'base')
        [IO.File]::SetLastWriteTimeUtc($p,$origin.AddMilliseconds(150))
    }
    $null=Invoke-CheckoutGit @('add','--all')
    $null=Invoke-CheckoutGit @('commit','--quiet','-m','initial')
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    if ($Existing) {
        $null=Invoke-CheckoutGit @('update-index','--assume-unchanged','--',$name)
    }
    [IO.File]::WriteAllText($first,'edit')
    [IO.File]::SetLastWriteTimeUtc($first,$origin.AddMilliseconds(620))
    if (!$Existing) {
        [IO.File]::WriteAllText($second,'next')
        [IO.File]::SetLastWriteTimeUtc($second,$origin.AddMilliseconds(830))
    }
    $index=Join-Path $repo '.git\index'
    $indexTime=if ($Existing){$origin.AddSeconds(3)} else {$origin.AddMilliseconds(400)}
    [IO.File]::SetLastWriteTimeUtc($index,$indexTime)
    $before=(Get-FileHash -LiteralPath $index).Hash
    $stampA=[IO.File]::GetLastWriteTimeUtc($first).Ticks
    $stampB=[IO.File]::GetLastWriteTimeUtc($second).Ticks
    $report.Existing=[bool]$Existing
    $report.Initial=Read-Changes
    $report.FlagsBefore=Invoke-CheckoutGit @('ls-files','-v','--debug')
    $all=if ($Existing){" M $name"} else {" M $name| M $sibling"}
    $hidden=if ($Existing){''}else{" M $sibling"}
    if ($Existing){Test-CheckoutValue $report.Initial '' 'initial assumption is hidden'}
    else {Test-CheckoutValue $report.Initial $all 'both equal-length edits are visible before the action'}
    Start-CheckoutWindow
    $probe.Resize(1290,840)
    if (!$Existing) {
        Invoke-CheckoutClick 'local'
        Wait-CheckoutCondition 'both files available in worktree list' {(Get-CheckoutRegion 'file-1') -and (Get-CheckoutRegion 'file-0')}
        Invoke-CheckoutClick 'file-0' -Secondary
        Invoke-CheckoutStep 'file-assume' 'plan-ready'
        Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $before 'creating an assumption preview does not refresh the actual index'
        Confirm-Checkout
    }
    Test-CheckoutValue (Get-TestFlags $name) 'h' 'only the intended path is hidden'
    Test-CheckoutValue (Get-TestFlags $sibling) 'H' 'unselected entry still has ordinary flags'
    $report.Hidden=Read-Changes
    $report.FlagsHidden=Invoke-CheckoutGit @('ls-files','-v','--debug')
    $marked=(Get-FileHash -LiteralPath $index).Hash
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    Invoke-CheckoutStep 'hub-index' 'index-flags-ready'
    Invoke-CheckoutStep 'restore-index-flag' 'plan-ready'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $marked 'restoration preview leaves the index unchanged'
    Confirm-Checkout
    $report.Restored=Read-Changes
    $report.FlagsRestored=Invoke-CheckoutGit @('ls-files','-v','--debug')
    Test-CheckoutValue (Get-TestFlags $name) 'H' 'normal index verification restored'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'no commit'
    foreach ($path in $name,$sibling) {
        Test-CheckoutValue (Invoke-CheckoutGit @('cat-file','blob',":$path")) 'base' 'staged blob unmodified'
    }
    Test-CheckoutValue ([IO.File]::GetLastWriteTimeUtc($first).Ticks) $stampA 'source file time preserved'
    Test-CheckoutValue ([IO.File]::GetLastWriteTimeUtc($second).Ticks) $stampB 'sibling file time preserved'
    Test-CheckoutValue ([IO.File]::ReadAllText($first)) 'edit' 'source edit preserved'
    Test-CheckoutValue ([IO.File]::ReadAllText($second)) $(if($Existing){'base'}else{'next'}) 'sibling bytes preserved'
    Test-CheckoutValue $report.Restored $all 'Git sees each modified file after restoring the flag'
    Test-CheckoutValue $report.Hidden $hidden 'a flag change never hides a modified sibling'
    Invoke-CheckoutClick 'local'
    Wait-CheckoutCondition 'worktree list shows restored edits' {
        (Get-CheckoutRegion 'file-0') -and ($Existing -or (Get-CheckoutRegion 'file-1'))
    }
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {Stop-CheckoutWindow}
if(!$report.Passed){throw 'Index timing check did not exit cleanly'}
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks, existing assumption=$Existing"
