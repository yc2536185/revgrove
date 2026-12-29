#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite object-cache -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds


$info = Join-Path $repo '.git\objects\info'
$cache = Join-Path $info 'commit-graph'
$lockFile = Join-Path $info 'commit-graph.lock'

function Open-ObjectReport {
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    Invoke-CheckoutStep 'hub-objects' 'object-report-ready'
}

function Test-PreservedData {
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','revgrove/recovery/old')) $old 'recovery ref retained'
    Test-CheckoutValue (Invoke-CheckoutGit @('cat-file','blob',$orphan)) 'keep object' 'unreachable object retained'
    Test-CheckoutValue (Invoke-CheckoutGit @('show',':file.txt')) 'staged change' 'staged content retained'
    Test-CheckoutValue ([IO.File]::ReadAllText((Join-Path $repo 'file.txt'))) 'local change' 'unstaged file retained'
    Test-CheckoutValue ([IO.File]::ReadAllText((Join-Path $repo 'ignored.txt'))) 'ignored' 'ignored file retained'
    Test-CheckoutValue ([IO.File]::ReadAllText((Join-Path $repo 'untracked.txt'))) 'keep object' 'untracked file retained'
    Test-CheckoutValue (Invoke-CheckoutGit @('count-objects','-v')) $counts 'same object counts and sizes'
}

try {
    $scratch = Join-Path $sample 'private-temp'
    $null = New-Item -ItemType Directory -Path $scratch
    [IO.File]::WriteAllText((Join-Path $scratch 'retain.txt'),'unrelated')
    $null = Invoke-CheckoutGit @('init','-q','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Local Objects')
    $null = Invoke-CheckoutGit @('config','--local','user.email','objects@example.invalid')
    $null = Invoke-CheckoutGit @('config','--local','gc.auto','0')
    $null = Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    [IO.File]::WriteAllText((Join-Path $repo '.gitignore'),'ignored.txt')
    [IO.File]::WriteAllText((Join-Path $repo 'file.txt'),'first')
    $null = Invoke-CheckoutGit @('add','--','.gitignore','file.txt')
    $null = Invoke-CheckoutGit @('commit','-q','-m','first')
    $old = Invoke-CheckoutGit @('rev-parse','HEAD')
    $null = Invoke-CheckoutGit @('branch','revgrove/recovery/old')
    [IO.File]::WriteAllText((Join-Path $repo 'file.txt'),'second')
    $null = Invoke-CheckoutGit @('add','--','file.txt')
    $null = Invoke-CheckoutGit @('commit','-q','-m','second')
    $head = Invoke-CheckoutGit @('rev-parse','HEAD')
    [IO.File]::WriteAllText((Join-Path $repo 'file.txt'),'staged change')
    $null = Invoke-CheckoutGit @('add','--','file.txt')
    [IO.File]::WriteAllText((Join-Path $repo 'file.txt'),'local change')
    [IO.File]::WriteAllText((Join-Path $repo 'ignored.txt'),'ignored')
    [IO.File]::WriteAllText((Join-Path $repo 'untracked.txt'),'keep object')
    $orphan = Invoke-CheckoutGit @('hash-object','-w','--','untracked.txt')
    $counts = Invoke-CheckoutGit @('count-objects','-v')
    Test-CheckoutValue ([IO.File]::Exists($cache)) 'False' 'fresh repository has no cache'
    Start-CheckoutWindow
    Open-ObjectReport
    Wait-CheckoutCondition 'absent cache can be previewed' {
        (Get-CheckoutRegion 'object-cache-missing') -and (Get-CheckoutRegion 'object-cache-preview')
    }
    Invoke-CheckoutStep 'object-cache-preview' 'plan-ready'
    Invoke-CheckoutClick 'plan-cancel'
    Test-CheckoutValue ([IO.File]::Exists($cache)) 'False' 'cancel leaves no cache'
    Test-CheckoutValue ([IO.File]::Exists($lockFile)) 'False' 'preview claimed no lock'
    Invoke-CheckoutClick 'close-hub'

    # Confirm read-only behavior while creation would otherwise be available.
    Restart-CheckoutReadOnly
    Open-ObjectReport
    Wait-CheckoutCondition 'read-only inventory offers no cache write' {
        (Get-CheckoutRegion 'object-cache-missing') -and !(Get-CheckoutRegion 'object-cache-preview')
    }
    Test-PreservedData
    if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode -ne 0) {
        throw 'The read-only fixture window did not close cleanly.'
    }
    $report.ReadOnlyExitCode = $probe.Child.ExitCode
    $probe.Dispose()
    $probe = [RevGroveProbe]::new()
    $layout = "$run\write-layout.json"
    $events = "$run\write-events.tsv"
    Start-CheckoutWindow
    Open-ObjectReport
    Invoke-CheckoutStep 'object-cache-preview' 'plan-ready'
    $null = Invoke-CheckoutGit @('branch','late',$old)
    Confirm-Checkout 'write-error'
    Test-CheckoutValue ([IO.File]::Exists($cache)) 'False' 'stale refs prevent publication'
    Test-CheckoutValue ([IO.File]::Exists($lockFile)) 'False' 'stale refs leave no lock'
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    $refs = Invoke-CheckoutGit @('for-each-ref')
    $logs = Invoke-CheckoutGit @('reflog','show','--all')
    Confirm-Checkout
    Test-CheckoutValue ([IO.File]::Exists($cache)) 'True' 'explicit confirmation publishes cache'
    Test-CheckoutValue ([IO.File]::Exists($lockFile)) 'False' 'published cache leaves no lock'
    $null = Invoke-CheckoutGit @('commit-graph','verify','--no-progress')
    $cacheHash = (Get-FileHash -LiteralPath $cache).Hash
    Test-CheckoutValue (Invoke-CheckoutGit @('for-each-ref')) $refs 'all references unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('reflog','show','--all')) $logs 'all reflogs unchanged'
    Test-PreservedData
    Open-ObjectReport
    Wait-CheckoutCondition 'verified state does not offer replacement' {
        (Get-CheckoutRegion 'object-cache-verified') -and !(Get-CheckoutRegion 'object-cache-preview')
    }
    Invoke-CheckoutStep 'reload-hub' 'object-report-ready'
    Test-CheckoutValue (Get-FileHash -LiteralPath $cache).Hash $cacheHash 'reverification does not rewrite cache'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '1' 'one explicit successful cache write'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '1' 'one rejected stale preview'
    Test-CheckoutValue ([IO.File]::ReadAllText((Join-Path $scratch 'retain.txt'))) 'unrelated' 'unrelated files in private temp retained'
    Test-CheckoutValue @(Get-ChildItem -LiteralPath $scratch -Filter 'sg-commit-graph-*' -Directory).Count '0' 'temporary commit-graph sandbox released'
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Object inventory window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks and $($report.Clicks.Count) clicks for local object statistics and commit-graph creation."
