#Requires -Version 7.2
# Explicit opt-in. The application uses a private desktop, but the actual
# Explorer windows on the interactive desktop may briefly become visible.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $RustExe,
    [Parameter(Mandatory)] [ValidatePattern('^[A-Fa-f0-9]{64}$')] [string] $ExpectedSHA256
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or ![Environment]::UserInteractive) { throw 'An interactive Windows session is required.' }
if ((Get-FileHash -LiteralPath $RustExe).Hash -ne $ExpectedSHA256) { throw 'Unexpected executable' }
. "$PSScriptRoot\checkout-probe.ps1" -Suite explorer -RustExe $RustExe -TimeoutSeconds 35
. "$PSScriptRoot\explorer-observer.ps1"
. "$PSScriptRoot\explorer-worktree.ps1"
. "$PSScriptRoot\explorer-conflict.ps1"
. "$PSScriptRoot\explorer-shortcut.ps1"
$report.ShellChecks = [Collections.Generic.List[object]]::new()
$report.Negatives = [Collections.Generic.List[object]]::new()
$report.Inputs = & "$PSScriptRoot\window-inputs.ps1"
$linked = Join-Path $sample '关联 工作树 02'
$leaf = '变更 100% & (1), 中文.cmd'
$changed = Join-Path $repo $leaf
$profileDir = Join-Path $run 'data'
$point = "sg-recovery-$id"
$recoveryRoot = Join-Path $profileDir 'recovery'
$recordDir = Join-Path $recoveryRoot $point

function Confirm-ExplorerTarget {
    param([string] $Name, [string] $Root, [string] $Directory, [string] $SelectedPath, [scriptblock] $Action)
    # The main, read-only and conflict windows share this private REVGROVE_DATA_DIR.
    $mode = ([RevGroveProbe]::ReadShared("$profileDir\session.json") | ConvertFrom-Json).choices.windows_explorer
    if ($mode -isnot [bool] -or !$mode) { throw "Windows Explorer was not selected for $Name" }
    $signal = if ($SelectedPath) { 'explorer-file-accepted' } else { 'explorer-folder-accepted' }
    $prior = Get-CheckoutCount $signal
    $obs = New-SgExplorerObservation -Root $Root
    $proof = [ordered]@{ Name=$Name; Expected=$Directory; Select=$SelectedPath; Evidence=$null; Cleanup=$null }
    $report.ShellChecks.Add($proof)
    Write-Host "Checking $Name"
    try {
        & $Action
        $options = @{Observation=$obs;Directory=$Directory;TimeoutSeconds=18}
        if ($SelectedPath) { $options.SelectedPath = $SelectedPath }
        # New ShellBrowserWindow objects can register a hidden, empty view
        # during navigation. Read the completed view, not a transient page.
        Wait-CheckoutCondition "$Name reached Shell through $signal" { (Get-CheckoutCount $signal) -eq $prior + 1 }
        $proof.Evidence = Wait-SgExplorerResult @options
    } finally {
        $proof.Cleanup = Close-SgExplorerWindows -Observation $obs
        $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$run\progress.json" -Encoding utf8NoBOM
    }
    Write-Host "Observed $Name, closed $($proof.Cleanup.Closed), preserved $($proof.Cleanup.Preserved)"
}

function Confirm-ExplorerDenied {
    param([string] $Name, [string] $Root, [string] $Signal, [scriptblock] $Action)
    $prior = Get-CheckoutCount $Signal
    $dirs = Get-CheckoutCount 'explorer-folder-accepted'
    $files = Get-CheckoutCount 'explorer-file-accepted'
    $obs = New-SgExplorerObservation -Root $Root
    Write-Host "Checking refusal $Name"
    & $Action
    Wait-CheckoutCondition "$Name rejected" { (Get-CheckoutCount $Signal) -gt $prior }
    $e = Assert-SgExplorerUnopened -Observation $obs
    if ((Get-CheckoutCount 'explorer-folder-accepted') -ne $dirs -or
        (Get-CheckoutCount 'explorer-file-accepted') -ne $files) { throw "Shell dispatched during $Name" }
    $report.Negatives.Add([ordered]@{Name=$Name;Signal=$Signal;Evidence=$e})
}

function Initialize-ExplorerSample {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Explorer Fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','shell@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    [IO.File]::WriteAllText($changed,"@exit /b 0`r`n")
    $null=Invoke-CheckoutGit @('add','--',$leaf)
    $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m','seed')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','topic','--',$linked,'HEAD')
    [IO.File]::WriteAllText($changed,'@echo unexpected>"%~dp0unexpected.txt"'+"`r`n")
    $null=[IO.Directory]::CreateDirectory($recordDir)
    $space=@{name='Explorer';tabs=@($repo,$linked);selected=0;repos=@(
        @{path=$repo;alias='Main A';verified_root=$true},
        @{path=$linked;alias='Topic B';verified_root=$true}
    )}
    $record=@{id=$point;root=$repo;when=1700000000;count=1;restored=$false}
    @{schema=2;choices=@{windows_explorer=$true};library=@{current=0;spaces=@($space)};recovery=@($record)} | ConvertTo-Json -Depth 9 |
        Set-Content -LiteralPath "$profileDir\session.json" -Encoding utf8NoBOM
    $report.GitRoot = Invoke-CheckoutGit @('rev-parse','--show-toplevel')
    if (!$report.GitRoot.Contains('/') -or [IO.Path]::GetFullPath($report.GitRoot) -ne $repo) {throw 'Git spelling not exercised'}
}

function Get-ExplorerRepoState {
    $status = Invoke-CheckoutGit @('status','--porcelain=v1','-z')
    $index = Invoke-CheckoutGit @('ls-files','--stage','-z')
    $topic = Invoke-CheckoutGit @('-C',$linked,'status','--porcelain=v1','-z')
    $head = Invoke-CheckoutGit @('rev-parse','HEAD','topic')
    $hash = (Get-FileHash -LiteralPath $changed).Hash
    return @($status,$index,$topic,$head,$hash) -join '|'
}

function Confirm-ExplorerChange([string] $Label) {
    Invoke-CheckoutClick 'file-0' -Secondary
    Confirm-ExplorerTarget -Name $Label -Root $sample -Directory $repo -SelectedPath $changed -Action {
        Invoke-CheckoutClick 'file-reveal'
    }
    if ([IO.File]::Exists("$repo\unexpected.txt")) { throw 'File unexpectedly executed' }
}

try {
    if ($report.SHA256 -ne $ExpectedSHA256) { throw 'Copy mismatch' }
    Initialize-ExplorerSample
    $before=Get-ExplorerRepoState
    Start-CheckoutWindow ''
    Wait-CheckoutCondition 'active main checkout and linked tab' {
        (Get-CheckoutRegion 'tab-1') -and (Get-CheckoutRegion 'folder') -and $probe.Title.Contains('Main A')
    }
    Confirm-ExplorerTarget -Name 'toolbar' -Root $sample -Directory $repo -Action { Invoke-CheckoutClick 'folder' }
    Confirm-ExplorerTarget -Name 'ctrl-e' -Root $sample -Directory $repo -Action {
        Invoke-SgExplorerShortcut -Probe $probe -Events $events
    }
    Invoke-CheckoutClick 'palette'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>Explorer'
    Wait-CheckoutCondition 'Explorer is the only palette result' {
        (Get-CheckoutRegion 'palette-row-0') -and !(Get-CheckoutRegion 'palette-row-1')
    }
    Confirm-ExplorerTarget -Name 'palette' -Root $sample -Directory $repo -Action {
        Invoke-CheckoutClick 'palette-row-0'
    }
    Invoke-CheckoutClick 'tab-0' -Secondary
    Confirm-ExplorerTarget -Name 'active-tab' -Root $sample -Directory $repo -Action {
        Invoke-CheckoutClick 'tab-explorer'
    }
    Invoke-CheckoutClick 'tab-1'
    Wait-CheckoutCondition 'linked checkout visited' {
        $probe.Title.Contains('Topic B') -and (Get-CheckoutRegion 'commit-0') -and (Get-CheckoutRegion 'folder')
    }
    Invoke-CheckoutClick 'tab-0'
    Wait-CheckoutCondition 'main checkout active again' {
        $probe.Title.Contains('Main A') -and (Get-CheckoutRegion 'commit-0') -and (Get-CheckoutRegion 'folder')
    }
    Invoke-CheckoutClick 'tab-1' -Secondary
    Confirm-ExplorerTarget -Name 'background-tab' -Root $sample -Directory $linked -Action {
        Invoke-CheckoutClick 'tab-explorer'
    }
    if (!$probe.Title.Contains('Main A')) {throw 'Background action changed the active checkout'}
    Invoke-CheckoutClick 'overview'
    Wait-CheckoutCondition 'overview verified linked checkout' {
        (Get-CheckoutRegion 'summary-complete') -and (Get-CheckoutRegion 'catalog-explorer-1')
    }
    Confirm-ExplorerTarget -Name 'overview' -Root $sample -Directory $linked -Action {
        Invoke-CheckoutClick 'catalog-explorer-1'
    }
    Invoke-CheckoutClick 'tab-0'
    Wait-CheckoutCondition 'back from the overview' { !(Get-CheckoutRegion 'catalog-search') -and (Get-CheckoutRegion 'manage-trees') }
    Invoke-ExplorerTreeChecks
    Invoke-CheckoutClick 'preferences'
    Invoke-CheckoutClick 'programs-page'
    Wait-CheckoutCondition 'Windows Explorer selected in the fixture profile' { Get-CheckoutRegion 'manager-windows-selected' }
    Invoke-CheckoutClick 'workspace-page'
    Confirm-ExplorerTarget -Name 'settings' -Root $profileDir -Directory $profileDir -Action { Invoke-CheckoutClick 'pref-location' }
    Invoke-CheckoutClick 'prefs-close'
    Invoke-CheckoutClick 'local'
    Confirm-ExplorerChange 'file-reveal'
    Invoke-CheckoutClick 'recovery'
    Confirm-ExplorerTarget -Name 'recovery-root' -Root $profileDir -Directory $recoveryRoot -Action {
        Invoke-CheckoutClick 'open-recovery-folder'
    }
    Confirm-ExplorerTarget -Name 'recovery-location' -Root $profileDir -Directory $recordDir -Action {
        Invoke-CheckoutClick 'recovery-location-0'
    }
    Invoke-CheckoutClick 'recovery-close'
    Invoke-CheckoutClick 'file-0' -Secondary
    Wait-CheckoutCondition 'file menu ready before removing file' { Get-CheckoutRegion 'file-reveal' }
    $saved = Join-Path $sample 'removed.cmd'
    [IO.File]::Move($changed,$saved)
    try {
        Confirm-ExplorerDenied -Name 'missing-file' -Root $sample -Signal 'explorer-item-rejected' -Action {
            Invoke-CheckoutClick 'file-reveal'
        }
    } finally { [IO.File]::Move($saved,$changed) }
    Restart-CheckoutReadOnly
    Wait-CheckoutCondition 'main checkout in read-only process' { $probe.Title.Contains('Main A') -and (Get-CheckoutRegion 'local') }
    Invoke-CheckoutClick 'local'
    Confirm-ExplorerChange 'read-only-file'
    Test-CheckoutValue (Get-ExplorerRepoState) $before 'main and linked HEAD, status, index entries and file bytes preserved'
    if ([IO.File]::Exists("$repo\unexpected.txt")) { throw 'File executed instead of being selected' }
} catch {
    $_ | Out-String | Set-Content -LiteralPath "$run\failure.txt" -Encoding utf8NoBOM
    throw
} finally {
    Stop-CheckoutWindow
}
if ($report.Forced -or $report.ExitCode -ne 0) { throw 'Fixture application did not exit cleanly.' }
$report.ReadOnlyExitCode = $report.ExitCode
Invoke-ExplorerConflictChecks
if ($report.ShellChecks.Count -ne 14 -or $report.Negatives.Count -ne 3) {throw 'Incomplete Shell matrix'}
if ((Get-FileHash -LiteralPath $exe).Hash -ne $ExpectedSHA256) { throw 'Executable changed' }
if (($report.Inputs | ConvertTo-Json -Compress) -cne ((& "$PSScriptRoot\window-inputs.ps1") | ConvertTo-Json -Compress)) {
    throw 'Probe inputs changed during the Explorer run'
}
$report.Passed = $true
$report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
Write-Host "PASS $($report.ShellChecks.Count) Explorer targets and $($report.Negatives.Count) rejections for $($report.SHA256)"
