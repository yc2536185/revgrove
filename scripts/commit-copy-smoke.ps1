#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)
# No profile or repository argument. Each run owns an empty profile, a
# private HWND per launch, and one temporary staging area with no remote.
. "$PSScriptRoot\checkout-probe.ps1" -Suite commit-copy -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

$profileDir=Join-Path $run 'data'
$vault=Join-Path $profileDir 'commit-drafts'
$session=Join-Path $profileDir 'session.json'
$first='copy-source-'+[guid]::NewGuid().ToString('N')
$second='copy-edit-'+[guid]::NewGuid().ToString('N')
$report.Windows=[Collections.Generic.List[object]]::new()
$report.Forced=$false
$script:mode='setup'

function Assert-ManualCopy([bool]$Condition,[string]$Reason) {
    if (!$Condition) {throw "Failed $Reason"}
    $report.Checks.Add($Reason)
}
function Wait-ManualCopy([string]$Control) {
    Wait-CheckoutCondition "visible $Control" { Get-CheckoutRegion $Control }
}
function Assert-ManualCopyAbsent([string[]]$Controls) {
    foreach ($control in $Controls) {
        Assert-ManualCopy (!(Get-CheckoutRegion $control)) "absent $control"
    }
}
function Open-ManualCopy([string]$Launch) {
    $script:mode=$Launch
    $script:layout=Join-Path $run "$Launch-layout.json"
    $script:events=Join-Path $run "$Launch-events.tsv"
    $script:probe=[RevGroveProbe]::new()
    $info=New-CheckoutProcess $exe
    $info.Environment['REVGROVE_DATA_DIR']=$profileDir
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_TIMINGS']=$events
    $info.Environment['USERPROFILE']=Join-Path $run 'home'
    $info.Environment['TMP']=$info.Environment['TEMP']=Join-Path $run 'temp'
    # The transient process restores just the generated profile's one
    # previously saved tab. The private probe quotes this single literal.
    $arg=if ($Launch -eq 'detached') {'--new-window'} else {$repo}
    $probe.Start($info,$arg,($Launch -eq 'readonly'))
    Wait-CheckoutCondition "$Launch private checkout" { (Get-CheckoutCount 'history-complete') -gt 0 }
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick '已暂存'
    if ($Launch -eq 'readonly') {
        Wait-ManualCopy 'window-mode'
        Assert-ManualCopyAbsent @('提交已暂存的修改','commit-copy','commit-copy-save')
    } else {
        Wait-CheckoutCondition 'staged file and commit controls ready' {
            (Get-CheckoutRegion '取消暂存文件') -and (Get-CheckoutRegion '提交已暂存的修改')
        }
        Invoke-CheckoutClick '提交已暂存的修改'
        Wait-CheckoutCondition 'approved commit editor' {
            (Get-CheckoutRegion 'commit-message') -and (Get-CheckoutRegion 'run-action')
        }
        if ($Launch -eq 'detached') {
            Wait-ManualCopy 'window-mode'
            Assert-ManualCopyAbsent @('commit-copy','commit-copy-save')
        } else {
            Wait-ManualCopy 'commit-copy'
        }
    }
    Assert-ManualCopy ((Get-CheckoutCount 'commit-copy-ready') -eq 0) "$Launch no automatic preview"
    Assert-ManualCopy ((Get-CheckoutCount 'commit-copy-filled') -eq 0) "$Launch no automatic restore"
    Assert-ManualCopy ((Get-CheckoutCount 'commit-copy-changed') -eq 0) "$Launch no automatic save"
}
function Close-ManualCopy([switch]$HasDraft) {
    if (!$probe.RequestClose()) {throw 'Private window not available'}
    if ($HasDraft) {
        Wait-ManualCopy 'draft-quit'
        Invoke-CheckoutClick 'draft-quit'
    }
    if (!$probe.Child.WaitForExit(25000)) {throw "No clean exit in $mode"}
    $report.ExitCode=$probe.Child.ExitCode
    $probe.Dispose()
    $report.Windows.Add(@{Mode=$mode;ExitCode=$report.ExitCode;Forced=$probe.Forced})
    $report.Forced=$report.Forced -or $probe.Forced
    $script:probe=$null
    Assert-ManualCopy ($report.ExitCode -eq 0 -and !$report.Forced) "$mode closed normally"
    Assert-ManualCopy ((Get-CheckoutCount 'write-ok') -eq 0) "$mode no Git write"
    Assert-ManualCopyPrivacy
}
function Get-ManualCopyIndex {
    return [ordered]@{
        Head=Invoke-CheckoutGit @('rev-parse','HEAD')
        Refs=Invoke-CheckoutGit @('show-ref')
        Log=Invoke-CheckoutGit @('reflog','show','--format=%H','HEAD')
        Index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        Staged=Invoke-CheckoutGit @('ls-files','--stage')
        File=(Get-FileHash -LiteralPath "$repo\one.txt").Hash
        Status=Invoke-CheckoutGit @('status','--porcelain')
    } | ConvertTo-Json -Compress
}
function Assert-ManualCopyPrivacy {
    $files=@(Get-ChildItem -File -Recurse -LiteralPath $profileDir)
    $files+=@(Get-ChildItem -File -LiteralPath $run | Where-Object Extension -in '.tsv','.json')
    foreach($file in $files) {
        $bytes=[IO.File]::ReadAllBytes($file.FullName)
        foreach($encoding in [Text.Encoding]::UTF8,[Text.Encoding]::Unicode) {
            $raw=$encoding.GetString($bytes)
            if ($raw.Contains($first) -or $raw.Contains($second)) {
                throw 'A synthetic message leaked into plaintext storage or diagnostics'
            }
        }
    }
    Assert-ManualCopy ((Get-ManualCopyIndex) -ceq $unchanged) "$mode HEAD, index, staged content, refs, log and worktree unchanged"
    $report.Checks.Add("$mode no message in profile, events or layout")
}
function Get-OnlyManualCopy {
    $files=@(Get-ChildItem -LiteralPath $vault -File -Force)
    if ($files.Count -ne 1 -or $files[0].Name -cnotmatch '^[a-f0-9]{64}\.bin$' -or
        [IO.Path]::GetDirectoryName($files[0].FullName) -cne $vault -or
        ($files[0].Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Expected one regular copy in this generated profile'
    }
    return $files[0].FullName
}
function Show-ManualCopy {
    Invoke-CheckoutStep 'commit-copy' 'commit-copy-ready'
    Wait-ManualCopy 'commit-copy-back'
    Assert-ManualCopyAbsent @('run-action','commit-message','commit-copy-confirm')
}
function Confirm-ManualCopy {
    Invoke-CheckoutStep 'commit-copy-confirm' 'commit-copy-changed'
    Wait-ManualCopy 'commit-copy-finished'
    Invoke-CheckoutClick 'commit-copy-back'
    Wait-ManualCopy 'commit-message'
}

try {
    $null=New-Item -ItemType Directory -Path "$run\temp"
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Draft Copy Fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','draft@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    [IO.File]::WriteAllText("$repo\one.txt",'base')
    $null=Invoke-CheckoutGit @('add','--','one.txt')
    $null=Invoke-CheckoutGit @('commit','--quiet','--no-gpg-sign','-m','initial')
    [IO.File]::WriteAllText("$repo\one.txt",'staged')
    $null=Invoke-CheckoutGit @('add','--','one.txt')
    $unchanged=Get-ManualCopyIndex

    Open-ManualCopy 'save'
    $probe.Text($first)
    $probe.Key(13)
    $probe.Key(13)
    $probe.Text('  中文原文  ')
    Show-ManualCopy
    Wait-ManualCopy 'commit-copy-absent'
    Invoke-CheckoutClick 'commit-copy-save'
    Wait-ManualCopy 'commit-copy-confirm'
    $probe.Key(13)
    Wait-ManualCopy 'commit-copy-confirm'
    $probe.Key(27)
    Wait-ManualCopy 'commit-copy-save'
    Assert-ManualCopy (!(Test-Path -LiteralPath $vault)) 'opening and cancelling never creates a directory'
    Invoke-CheckoutClick 'commit-copy-save'
    Confirm-ManualCopy
    $file=Get-OnlyManualCopy
    $saved=(Get-FileHash -LiteralPath $file).Hash
    Close-ManualCopy -HasDraft

    $sessionHash=(Get-FileHash -LiteralPath $session).Hash
    foreach ($window in 'detached','readonly') {
        Open-ManualCopy $window
        Close-ManualCopy
        Assert-ManualCopy ((Get-FileHash -LiteralPath $session).Hash -eq $sessionHash) "$window session unchanged"
        Assert-ManualCopy ((Get-FileHash -LiteralPath $file).Hash -eq $saved) "$window copy unchanged"
    }

    Open-ManualCopy 'restore'
    Show-ManualCopy
    Wait-ManualCopy 'commit-copy-fill'
    Assert-ManualCopyAbsent @('commit-copy-save','commit-copy-equal')
    Invoke-CheckoutClick 'commit-copy-back'
    $probe.Text($second)
    Show-ManualCopy
    Invoke-CheckoutClick 'commit-copy-fill'
    Invoke-CheckoutClick 'commit-copy-cancel'
    Wait-ManualCopy 'commit-copy-save'
    Invoke-CheckoutClick 'commit-copy-fill'
    Invoke-CheckoutStep 'commit-copy-confirm' 'commit-copy-filled'
    Wait-ManualCopy 'commit-message'
    Show-ManualCopy
    Wait-ManualCopy 'commit-copy-equal'
    Assert-ManualCopyAbsent @('commit-copy-save','commit-copy-fill')
    Invoke-CheckoutClick 'commit-copy-back'
    Invoke-CheckoutClick 'commit-message' -Secondary
    Invoke-CheckoutClick 'input-undo'
    Show-ManualCopy
    Wait-ManualCopy 'commit-copy-save'
    Wait-ManualCopy 'commit-copy-fill'
    Assert-ManualCopyAbsent @('commit-copy-equal')
    Invoke-CheckoutClick 'commit-copy-save'
    Invoke-CheckoutClick 'commit-copy-cancel'
    Assert-ManualCopy ((Get-FileHash -LiteralPath $file).Hash -eq $saved) 'cancelled overwrite retained original ciphertext'
    Invoke-CheckoutClick 'commit-copy-save'
    Confirm-ManualCopy
    $file=Get-OnlyManualCopy
    $updated=(Get-FileHash -LiteralPath $file).Hash
    Assert-ManualCopy ($updated -ne $saved) 'explicit overwrite published a new encrypted copy'
    Show-ManualCopy
    Wait-ManualCopy 'commit-copy-equal'
    Invoke-CheckoutClick 'commit-copy-remove'
    Wait-ManualCopy 'commit-copy-confirm'
    # Simulate an interrupted update after preview. Only move this one
    # generated and verified fixture file. Never replace a destination.
    $held=[IO.Path]::ChangeExtension($file,'.previous')
    if ([IO.Path]::GetDirectoryName($held) -cne $vault) {throw 'Unexpected retained path'}
    [IO.File]::Move($file,$held)
    Invoke-CheckoutStep 'commit-copy-confirm' 'commit-copy-refused'
    Wait-ManualCopy 'commit-copy-failed'
    Assert-ManualCopy ((Get-FileHash -LiteralPath $held).Hash -eq $updated) 'stale delete approval refused'
    Invoke-CheckoutClick 'commit-copy-back'
    Close-ManualCopy -HasDraft

    Open-ManualCopy 'recover'
    Show-ManualCopy
    Wait-ManualCopy 'commit-copy-switch'
    Assert-ManualCopyAbsent @('commit-copy-save','commit-copy-remove')
    Invoke-CheckoutClick 'commit-copy-switch'
    Wait-ManualCopy 'commit-copy-reinstate'
    Assert-ManualCopyAbsent @('commit-copy-remove')
    Invoke-CheckoutClick 'commit-copy-reinstate'
    Confirm-ManualCopy
    $file=Get-OnlyManualCopy
    Assert-ManualCopy ((Get-FileHash -LiteralPath $file).Hash -eq $updated) 'explicit reinstatement kept original bytes'
    Show-ManualCopy
    Wait-ManualCopy 'commit-copy-fill'
    Invoke-CheckoutClick 'commit-copy-remove'
    Invoke-CheckoutClick 'commit-copy-cancel'
    Assert-ManualCopy ((Get-FileHash -LiteralPath $file).Hash -eq $updated) 'cancelled deletion retained the copy'
    Invoke-CheckoutClick 'commit-copy-remove'
    Confirm-ManualCopy
    Assert-ManualCopy (@(Get-ChildItem -LiteralPath $vault -Force).Count -eq 0) 'explicit deletion left no data files'
    Close-ManualCopy
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    if ($null -ne $probe) {
        try {
            if ($null -ne $probe.Child -and !$probe.Child.HasExited -and $probe.RequestClose()) {
                [Threading.Thread]::Sleep(500)
                if (!$probe.Child.HasExited -and (Get-CheckoutRegion 'draft-quit')) {
                    Invoke-CheckoutClick 'draft-quit'
                }
            }
        } finally {
            $probe.Dispose()
            $report.Forced=$report.Forced -or $probe.Forced
        }
    }
    $report|ConvertTo-Json -Depth 5|Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
Write-Host "PASS commit-copy, $($report.Windows.Count) windows, $($report.Checks.Count) checks"
