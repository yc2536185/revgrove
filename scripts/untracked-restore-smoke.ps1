#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite untracked-restore -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds


$profileDir = Join-Path $sample 'profile'
$storage = Join-Path $profileDir 'recovery'
$session = Join-Path $profileDir 'session.json'
$file = Join-Path $repo 'a-selected.txt'
$sibling = Join-Path $repo 'dir\other.txt'
$ignored = Join-Path $repo 'ignored.out'
$lateCopy = Join-Path $sample 'saved-new-file'
$indexFile = Join-Path $repo '.git\index'

function Test-OtherPaths {
    Test-CheckoutValue ([IO.File]::ReadAllText($ignored)) 'ignored' 'ignored file untouched'
    Test-CheckoutValue ([IO.File]::ReadAllText($sibling)) 'sibling' 'folder sibling untouched'
    Test-CheckoutValue ([IO.File]::ReadAllText((Join-Path $repo 'tracked'))) 'tracked' 'tracked contents retained'
    Test-CheckoutValue (Get-FileHash -LiteralPath $indexFile).Hash $indexHash 'same index bytes'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'same HEAD'
}
function Test-MoveRecord([bool] $Restored) {
    if (![IO.File]::Exists($session)) { return $false }
    $config = [RevGroveProbe]::ReadShared($session) | ConvertFrom-Json -AsHashtable
    return $config.Contains('recovery') -and $config.recovery.Count -eq 1 -and
        $config.recovery[0].id -eq $point.Name -and $config.recovery[0].restored -eq $Restored
}

function Open-UntrackedContext([string] $Row) {
    # A second right-click on an opening menu dismisses it. Wait for the
    # previous popup to leave and the new selection's actual preview to
    # arrive. A folder does not request its own file preview.
    Wait-CheckoutCondition "menu closed before selecting $Row" { !(Get-CheckoutRegion 'copy-relative') }
    $previous=Get-CheckoutCount 'diff-ready'
    Invoke-CheckoutStep $Row 'change-selection count=1'
    if ($Row.StartsWith('file-')) {
        Wait-CheckoutCondition "$Row selection has a fresh Diff" {
            (Get-CheckoutCount 'diff-ready') -gt $previous -and (Get-CheckoutRegion $Row)
        }
    }
    Invoke-CheckoutClick $Row -Secondary
    Wait-CheckoutCondition "opened $Row menu" { Get-CheckoutRegion 'copy-relative' }
}

try {
    $null = New-Item -ItemType Directory -Path $profileDir,(Join-Path $repo 'dir')
    $null = Invoke-CheckoutGit @('init','-q','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Untracked recovery')
    $null = Invoke-CheckoutGit @('config','--local','user.email','recovery@example.invalid')
    $null = Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    [IO.File]::WriteAllText((Join-Path $repo '.gitignore'),'ignored.out')
    [IO.File]::WriteAllText((Join-Path $repo 'tracked'),'tracked')
    $null = Invoke-CheckoutGit @('add','--','.gitignore','tracked')
    $null = Invoke-CheckoutGit @('commit','-q','-m','base')
    $head = Invoke-CheckoutGit @('rev-parse','HEAD')
    $indexHash = (Get-FileHash -LiteralPath $indexFile).Hash
    [IO.File]::WriteAllText($file,'first')
    [IO.File]::WriteAllText($sibling,'sibling')
    [IO.File]::WriteAllText($ignored,'ignored')
    Start-CheckoutWindow
    Wait-CheckoutCondition 'first history Diff loaded' { (Get-CheckoutCount 'diff-ready') -ge 1 }
    Invoke-CheckoutStep 'local' 'diff-ready'
    Open-UntrackedContext 'change-dir-0'
    Wait-CheckoutCondition 'directory context does not offer moving files' {
        (Get-CheckoutRegion 'copy-relative') -and !(Get-CheckoutRegion 'file-move-untracked')
    }
    $probe.Key(27)
    Open-UntrackedContext 'file-0'
    Invoke-CheckoutStep 'file-move-untracked' 'plan-ready'
    Invoke-CheckoutClick 'plan-cancel'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'first' 'preview did not move the file'
    Test-CheckoutValue ([IO.Directory]::Exists($storage)) 'False' 'preview created no recovery directory'
    Invoke-CheckoutClick 'file-0'
    Invoke-CheckoutClick 'recovery'
    Invoke-CheckoutStep 'move-untracked' 'plan-ready'
    [IO.File]::WriteAllText($file,'other')
    Confirm-Checkout 'write-error'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'other' 'same-length change invalidated previous preview'
    Test-CheckoutValue ([IO.Directory]::Exists($storage)) 'False' 'stale plan created no archive'
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout
    Test-CheckoutValue ([IO.File]::Exists($file)) 'False' 'only selected file moved'
    $points = @(Get-ChildItem -LiteralPath $storage -Directory -Filter 'sg-recovery-untracked-*')
    Test-CheckoutValue $points.Count '1' 'one recovery point'
    $point = $points[0]
    $payload = Join-Path $point.FullName 'file-000.payload'
    Test-CheckoutValue ([IO.File]::ReadAllText($payload)) 'other' 'reviewed bytes retained'
    Wait-CheckoutCondition 'session stores only the recovery record' { Test-MoveRecord $false }
    Test-OtherPaths

    Restart-CheckoutReadOnly
    Wait-CheckoutCondition 'read-only history Diff loaded' { (Get-CheckoutCount 'diff-ready') -ge 1 }
    Invoke-CheckoutStep 'local' 'diff-ready'
    Open-UntrackedContext 'file-0'
    Wait-CheckoutCondition 'read-only session offers no move or restore' {
        (Get-CheckoutRegion 'copy-relative') -and !(Get-CheckoutRegion 'file-move-untracked') -and !(Get-CheckoutRegion 'recovery')
    }
    Test-CheckoutValue ([IO.File]::ReadAllText($payload)) 'other' 'restart preserved original file'
    if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode -ne 0) {
        throw 'Read-only recovery session did not close normally.'
    }
    $report.ReadOnlyExitCode = $probe.Child.ExitCode
    $probe.Dispose()
    $probe = [RevGroveProbe]::new()
    $layout = "$run\restore-layout.json"
    $events = "$run\restore-events.tsv"
    Start-CheckoutWindow
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick 'recovery'
    Invoke-CheckoutStep 'recover-0' 'plan-ready'
    [IO.File]::WriteAllText($file,'late user file')
    Confirm-Checkout 'write-error'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'late user file' 'new file wins at original path'
    Test-CheckoutValue ([IO.File]::ReadAllText($payload)) 'other' 'rejected restore left archive available'
    Test-CheckoutValue (Test-MoveRecord $false) 'True' 'failed restore not marked as restored'
    # Both paths are known children of this run's private fixture. Preserve
    # the newer file elsewhere in the sample before retrying restoration.
    if (![IO.Path]::GetFullPath($file).StartsWith("$sample\") -or ![IO.Path]::GetFullPath($lateCopy).StartsWith("$sample\")) { throw 'Unsafe fixture path.' }
    [IO.File]::Move($file,$lateCopy,$false)
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'other' 'restored selected bytes'
    Test-CheckoutValue ([IO.File]::ReadAllText($lateCopy)) 'late user file' 'newer version still available'
    Test-CheckoutValue ([IO.File]::Exists($payload)) 'False' 'same original file moved back'
    Test-CheckoutValue ([IO.File]::Exists((Join-Path $point.FullName 'untracked.bin'))) 'True' 'manifest retained'
    Wait-CheckoutCondition 'successful restore saved in session' { Test-MoveRecord $true }
    Test-OtherPaths
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Untracked file window did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks and $($report.Clicks.Count) clicks for reversible untracked files."
