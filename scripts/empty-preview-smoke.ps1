#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=40
)
. "$PSScriptRoot\checkout-probe.ps1" -Suite empty-preview -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
function Test-EmptyPreview([string]$Marker){
    Wait-CheckoutCondition "finished $Marker" {
        (Get-CheckoutRegion $Marker) -and !(Get-CheckoutRegion 'diff-loading') -and
            !(Get-CheckoutRegion 'diff-pick-file') -and !(Get-CheckoutRegion 'encoding')
    }
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Preview')
    $null=Invoke-CheckoutGit @('config','--local','user.email','preview@example.invalid')
    $file=Join-Path $repo '示例.txt'
    [IO.File]::WriteAllText($file,"base"+[char]10)
    $null=Invoke-CheckoutGit @('add','--','示例.txt')
    $null=Invoke-CheckoutGit @('commit','--no-gpg-sign','-q','-m','Initial files')
    $null=Invoke-CheckoutGit @('commit','--no-gpg-sign','-q','--allow-empty','-m','No file changes')
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    $index=Invoke-CheckoutGit @('rev-parse','--path-format=absolute','--git-path','index')
    $sum=(Get-FileHash -LiteralPath $index).Hash
    Start-CheckoutWindow
    Test-EmptyPreview 'diff-empty-commit'
    Invoke-CheckoutStep 'empty-commit-details' 'commit-info-ready'
    Invoke-CheckoutClick 'details'
    Test-EmptyPreview 'diff-empty-commit'
    Invoke-CheckoutStep 'commit-1' 'diff-ready'
    Wait-CheckoutCondition 'selected file after an empty changeset' {
        (Get-CheckoutRegion 'encoding') -and !(Get-CheckoutRegion 'diff-empty-commit')
    }
    Invoke-CheckoutClick 'commit-1' -Secondary
    Invoke-CheckoutStep 'commit-head' 'compare-snapshots'
    Test-EmptyPreview 'diff-identical'
    Invoke-CheckoutStep 'swap' 'compare-snapshots'
    Test-EmptyPreview 'diff-identical'
    Invoke-CheckoutClick 'leave-compare'
    Invoke-CheckoutClick 'local'
    Test-EmptyPreview 'diff-clean'
    Invoke-CheckoutClick '已暂存'
    Test-EmptyPreview 'diff-index-empty'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $sum 'empty comparison preserved the index'
    [IO.File]::WriteAllText($file,"local only"+[char]10)
    $probe.Key(0x74)
    Wait-CheckoutCondition 'working edit available from empty index' {
        (Get-CheckoutRegion 'diff-index-empty') -and (Get-CheckoutRegion 'diff-other-side')
    }
    Invoke-CheckoutStep 'diff-other-side' 'diff-ready'
    Wait-CheckoutCondition 'working edit is really visible' {
        (Get-CheckoutRegion 'encoding') -and (Get-CheckoutRegion 'pane-worktree') -and !(Get-CheckoutRegion 'diff-index-empty')
    }
    $null=Invoke-CheckoutGit @('add','--','示例.txt')
    $staged=(Get-FileHash -LiteralPath $index).Hash
    $probe.Key(0x74)
    Wait-CheckoutCondition 'index change available from clean working side' {
        (Get-CheckoutRegion 'diff-clean') -and (Get-CheckoutRegion 'diff-other-side')
    }
    Invoke-CheckoutStep 'diff-other-side' 'diff-ready'
    Wait-CheckoutCondition 'index patch is really visible' {
        (Get-CheckoutRegion 'encoding') -and (Get-CheckoutRegion 'pane-index') -and !(Get-CheckoutRegion 'diff-clean')
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'did not commit'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $staged 'retained staged data'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) ("local only"+[char]10) 'working file byte content preserved'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no queued worktree writes'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') 0 'no failed worktree writes'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally { Stop-CheckoutWindow }
if (!$report.Passed){throw 'Window did not close normally'}
Write-Host "PASS $($report.Checks.Count) empty comparison, local sides and deferred reads"
