#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite stage-file -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds


$name = 'tracked.txt'
$tracked = Join-Path $repo $name
$newName = '--新文件 [1].txt'
$newFile = Join-Path $repo $newName
$index = Join-Path $repo '.git\index'
$report.Rejections = [Collections.Generic.List[string]]::new()
$report.Sessions = [Collections.Generic.List[string]]::new()

function Start-StageWindow([string] $Case, [switch] $Staged) {
    $script:layout = "$run\$Case-layout.json"
    $script:events = "$run\$Case-events.tsv"
    $report.Sessions.Add($Case)
    Start-CheckoutWindow
    Invoke-CheckoutStep 'local' 'local-open'
    if ($Staged) { Invoke-CheckoutClick '已暂存' }
    $action = if ($Staged) { '取消暂存文件' } else { '暂存文件' }
    Wait-CheckoutCondition "$Case automatically displays one eligible file" {
        (Get-CheckoutRegion 'file-0') -and !(Get-CheckoutRegion 'file-1') -and (Get-CheckoutRegion $action)
    }
}

function Close-StageWindow {
    if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode -ne 0) {
        throw 'The stage fixture window did not close normally.'
    }
    $probe.Dispose()
    $script:probe = [RevGroveProbe]::new()
}

function Open-StageConfirmation([string] $Button) {
    $before = (Get-FileHash -LiteralPath $index).Hash
    Invoke-CheckoutStep $Button 'stage-file-ready'
    Wait-CheckoutCondition 'only a checked file has a confirmation' {
        (Get-CheckoutRegion 'run-action') -and (Get-CheckoutRegion 'cancel-action')
    }
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $before 'no index change during preview'
}

function Reject-StaleFile {
    # A watcher may detect a stale view before enqueueing a write. The
    # checked operation independently verifies it even without a watch event.
    $before = (Get-FileHash -LiteralPath $index).Hash
    $errors = Get-CheckoutCount 'write-error'
    $stale = Get-CheckoutCount 'stage-file-stale'
    $success = Get-CheckoutCount 'write-ok'
    Invoke-CheckoutClick 'run-action'
    Wait-CheckoutCondition 'stale content rejected without another confirmation' {
        ((Get-CheckoutCount 'write-error') -gt $errors -or (Get-CheckoutCount 'stage-file-stale') -gt $stale) -and
            (Get-CheckoutRegion 'cancel-action') -and !(Get-CheckoutRegion 'run-action')
    }
    if ((Get-CheckoutCount 'write-error') -gt $errors) { $report.Rejections.Add('operation') }
    else { $report.Rejections.Add('view') }
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') $success 'no successful write for stale selection'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $before 'rejected confirmation retained current index'
    Invoke-CheckoutClick 'cancel-action'
}

function Confirm-StageFile {
    $old = Get-CheckoutCount 'stage-file-confirmed'
    $history = Get-CheckoutCount 'history-complete'
    Invoke-CheckoutStep 'run-action' 'write-ok'
    Wait-CheckoutCondition 'confirmed one-file action refreshed the checkout' {
        (Get-CheckoutCount 'stage-file-confirmed') -eq $old + 1 -and (Get-CheckoutCount 'history-complete') -gt $history
    }
}

function Set-IndexBlob([string] $Text) {
    # Only replace the index blob. The current worktree bytes, file ID
    # and timestamp stay unchanged so checking just the worktree cannot pass.
    $data = Join-Path $sample 'replacement-blob'
    [IO.File]::WriteAllText($data,$Text)
    $id = Invoke-CheckoutGit @('hash-object','--no-filters','-w','--',$data)
    $null = Invoke-CheckoutGit @('update-index','--cacheinfo','100644',$id,$name)
}

function Get-StageStatus {
    return (Invoke-CheckoutGit @('status','--porcelain=v1','--untracked-files=all','--',$name))
}

try {
    $null = Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','File Review')
    $null = Invoke-CheckoutGit @('config','--local','user.email','file-review@example.invalid')
    $null = Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    [IO.File]::WriteAllText($tracked,'base')
    $null = Invoke-CheckoutGit @('add','--',$name)
    $null = Invoke-CheckoutGit @('commit','--quiet','-m','base')
    $head = Invoke-CheckoutGit @('rev-parse','HEAD')
    [IO.File]::WriteAllText($tracked,'alpha')
    Start-StageWindow 'same-length'
    Open-StageConfirmation '暂存文件'
    $probe.Key(27)
    Wait-CheckoutCondition 'escape closes without a write' { !(Get-CheckoutRegion 'cancel-action') }
    Test-CheckoutValue (Invoke-CheckoutGit @('show',':tracked.txt')) 'base' 'escape preserves old index'
    Open-StageConfirmation '暂存文件'
    $oldTime = [IO.File]::GetLastWriteTimeUtc($tracked)
    [IO.File]::WriteAllText($tracked,'bravo')
    [IO.File]::SetLastWriteTimeUtc($tracked,$oldTime)
    Test-CheckoutValue (Get-StageStatus) ' M tracked.txt' 'same length and same XY worktree update'
    Reject-StaleFile
    Test-CheckoutValue (Invoke-CheckoutGit @('show',':tracked.txt')) 'base' 'newer bytes not staged'
    Test-CheckoutValue ([IO.File]::ReadAllText($tracked)) 'bravo' 'late worktree edit retained'
    Close-StageWindow

    Start-StageWindow 'replacement'
    Open-StageConfirmation '暂存文件'
    $saved = Join-Path $sample 'original-copy'
    if (![IO.Path]::GetFullPath($tracked).StartsWith("$sample\") -or ![IO.Path]::GetFullPath($saved).StartsWith("$sample\")) { throw 'Unsafe fixture path.' }
    [IO.File]::Move($tracked,$saved,$false)
    [IO.File]::WriteAllText($tracked,'bravo')
    [IO.File]::SetLastWriteTimeUtc($tracked,$oldTime)
    Reject-StaleFile
    Test-CheckoutValue ([IO.File]::ReadAllText($saved)) 'bravo' 'old file untouched'
    Test-CheckoutValue ([IO.File]::ReadAllText($tracked)) 'bravo' 'same-name replacement retained'
    Close-StageWindow

    Set-IndexBlob 'index-A'
    Start-StageWindow 'mixed-stage'
    Test-CheckoutValue (Get-StageStatus) 'MM tracked.txt' 'mixed stage selection'
    Open-StageConfirmation '暂存文件'
    Set-IndexBlob 'index-B'
    Test-CheckoutValue (Get-StageStatus) 'MM tracked.txt' 'same XY after changing only index'
    Reject-StaleFile
    Test-CheckoutValue (Invoke-CheckoutGit @('show',':tracked.txt')) 'index-B' 'stage kept newly indexed data'
    Close-StageWindow

    Start-StageWindow 'mixed-unstage' -Staged
    Open-StageConfirmation '取消暂存文件'
    Set-IndexBlob 'index-C'
    Test-CheckoutValue (Get-StageStatus) 'MM tracked.txt' 'same XY before unstage'
    Reject-StaleFile
    Test-CheckoutValue (Invoke-CheckoutGit @('show',':tracked.txt')) 'index-C' 'unstage kept newer index'
    Test-CheckoutValue ([IO.File]::ReadAllText($tracked)) 'bravo' 'unstage did not edit worktree'
    Close-StageWindow

    Start-StageWindow 'reviewed-mixed-unstage' -Staged
    Open-StageConfirmation '取消暂存文件'
    Confirm-StageFile
    Test-CheckoutValue (Invoke-CheckoutGit @('show',':tracked.txt')) 'base' 'reviewed unstage restored HEAD in index'
    Test-CheckoutValue ([IO.File]::ReadAllText($tracked)) 'bravo' 'mixed worktree retained'
    Close-StageWindow

    Set-IndexBlob 'index-D'
    Start-StageWindow 'reviewed-mixed-stage'
    Test-CheckoutValue (Get-StageStatus) 'MM tracked.txt' 'fresh mixed approval'
    Open-StageConfirmation '暂存文件'
    Confirm-StageFile
    Test-CheckoutValue (Invoke-CheckoutGit @('show',':tracked.txt')) 'bravo' 'reviewed mixed stage uses working bytes'
    Test-CheckoutValue ([IO.File]::ReadAllText($tracked)) 'bravo' 'successful stage left working file unchanged'
    Close-StageWindow

    [IO.File]::WriteAllText($tracked,'base')
    $null = Invoke-CheckoutGit @('add','--',$name)
    [IO.File]::WriteAllText($newFile,'first')
    Start-StageWindow 'untracked-auto'
    # No file row click. The viewer selected the untracked no-index diff.
    Open-StageConfirmation '暂存文件'
    [IO.File]::WriteAllText($newFile,'other')
    Reject-StaleFile
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','--',$newName)) '' 'late untracked file remains outside index'
    Close-StageWindow

    Start-StageWindow 'untracked-menu'
    Invoke-CheckoutClick 'file-0'
    Invoke-CheckoutClick 'file-0' -Secondary
    Open-StageConfirmation 'file-stage'
    Confirm-StageFile
    Test-CheckoutValue (Invoke-CheckoutGit @('show',(':' + $newName))) 'other' 'menu stages exact literal name'
    Test-CheckoutValue ([IO.File]::ReadAllText($newFile)) 'other' 'untracked source preserved'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'HEAD unchanged'
    Test-CheckoutValue $report.Rejections.Count '5' 'all five stale approvals rejected'
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Stage file window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks and $($report.Clicks.Count) clicks for reviewed single-file stage/unstage."
