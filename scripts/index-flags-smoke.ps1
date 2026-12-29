#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite index-flags -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

function Get-FixtureFlag([string] $Name, [string] $Folder = $repo) {
    $entry = Invoke-CheckoutGit @('-C',$Folder,'ls-files','-v','-z','--',$Name)
    if ($entry.Length -lt 3) { throw "Missing index record $Name" }
    return $entry.Substring(0,1)
}
function Read-FlagFrame {
    return ([RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable)
}
function Test-FlagPage($Frame) {
    # The filter and row IDs are shared by all manager pages. These two
    # scopes and the inspection action belong to the loaded index list.
    return $Frame.Contains('hub-assumed') -and $Frame.Contains('hub-skipped') -and
        $Frame.Contains('hub-all') -and $Frame.Contains('hub-filter') -and
        $Frame.Contains('review-index-flag') -and $Frame.Contains('hub-row-0') -and
        !$Frame.Contains('plan-cancel') -and !$Frame.Contains('plan-confirm')
}
function Test-EditableFlagRows($Frame,[int]$Rows,[switch]$Focused) {
    if (!(Test-FlagPage $Frame) -or !$Frame.Contains('restore-index-flag') -or
        $Frame.Contains('index-flags-protected') -or @($Frame.Keys -cmatch '^hub-row-\d+$').Count -ne $Rows) {return $false}
    for ($i=0; $i -lt $Rows; $i++) {
        if (!$Frame.Contains("hub-row-$i")) {return $false}
    }
    if (!$Focused) {return $true}
    $field=$Frame['hub-filter']
    $ready=$Frame['text-input-ready']
    return $ready -and $ready.Count -eq 4 -and $field.Count -eq 4 -and
        $ready[2] -gt 2 -and $ready[3] -gt 2 -and
        [Math]::Abs($ready[0]-$field[0])+2 -le $field[2]/2 -and
        [Math]::Abs($ready[1]-$field[1])+2 -le $field[3]/2
}
function Open-FlagManager {
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    Wait-CheckoutCondition 'branch manager painted before opening index flags' {
        $v=Read-FlagFrame
        $v.Contains('hub-local') -and $v.Contains('hub-index') -and !$v.Contains('hub-assumed')
    }
    Invoke-CheckoutStep 'hub-index' 'index-flags-ready'
}
function Find-FlaggedPath([string] $Term,[int] $Before) {
    Wait-CheckoutCondition "unfiltered index list before $Term" {Test-EditableFlagRows (Read-FlagFrame) $Before}
    Invoke-CheckoutClick 'hub-filter'
    Wait-CheckoutCondition "index filter focused before $Term" {Test-EditableFlagRows (Read-FlagFrame) $Before -Focused}
    Send-CheckoutFieldText 'hub-filter' 'review-index-flag' $Term
    Wait-CheckoutCondition "single match for $Term" {Test-EditableFlagRows (Read-FlagFrame) 1 -Focused}
}
function Close-FlagManager {
    Invoke-CheckoutClick 'close-hub'
    Wait-CheckoutCondition 'index manager no longer covers the checkout' {
        $v=Read-FlagFrame
        $v.Contains('tab-0') -and !$v.Contains('close-hub') -and !$v.Contains('hub-filter')
    }
}
function Get-FixtureIndexHash([string] $Folder = $repo) {
    $file = Invoke-CheckoutGit @('-C',$Folder,'rev-parse','--path-format=absolute','--git-path','index')
    return (Get-FileHash -LiteralPath $file).Hash
}
try {
    $null = Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Flag Test')
    $null = Invoke-CheckoutGit @('config','--local','user.email','flags@example.invalid')
    $name = '中文 [1].txt'
    $working = Join-Path $repo $name
    foreach ($item in @($name,'manual','both')) { [IO.File]::WriteAllText((Join-Path $repo $item),'base') }
    $null = New-Item -ItemType Directory -Path "$repo\inside","$repo\outside"
    [IO.File]::WriteAllText("$repo\inside\data",'inside')
    [IO.File]::WriteAllText("$repo\outside\data",'outside')
    $null = Invoke-CheckoutGit @('add','--all')
    $null = Invoke-CheckoutGit @('commit','--quiet','-m','initial')
    $null = Invoke-CheckoutGit @('worktree','add','--quiet','-b','linked','--',$linked,'HEAD')
    $null = Invoke-CheckoutGit @('-C',$linked,'sparse-checkout','set','--cone','inside')
    $sparse = Get-FixtureIndexHash $linked
    $null = Invoke-CheckoutGit @('update-index','--assume-unchanged','--','both')
    $null = Invoke-CheckoutGit @('update-index','--skip-worktree','--','manual','both')
    [IO.File]::WriteAllText($working,'edit')
    $initial = Get-FixtureIndexHash
    Start-CheckoutWindow
    $probe.Resize(1330,960)
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick 'file-0' -Secondary
    Invoke-CheckoutStep 'file-assume' 'plan-ready'
    Test-CheckoutValue (Get-FixtureIndexHash) $initial 'preview left the index untouched'
    [IO.File]::WriteAllText($working,'late')
    Confirm-Checkout 'write-error'
    Test-CheckoutValue (Get-FixtureIndexHash) $initial 'same-length edit invalidated preview'
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout
    Test-CheckoutValue (Get-FixtureFlag $name) 'h' 'assume-unchanged set only after confirmation'
    Test-CheckoutValue (Get-FixtureFlag 'both') 's' 'dual flag unchanged'
    Test-CheckoutValue (Get-FixtureFlag 'manual') 'S' 'manual skip unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('cat-file','blob',":$name")) 'base' 'no content staged'
    Test-CheckoutValue ([IO.File]::ReadAllText($working)) 'late' 'worktree bytes unchanged'
    Test-CheckoutValue (Get-FixtureIndexHash $linked) $sparse 'linked index untouched'

    Invoke-CheckoutClick 'local'
    Invoke-CheckoutStep 'index-flags' 'index-flags-ready'
    Wait-CheckoutCondition 'all three hidden entries visible' {Test-EditableFlagRows (Read-FlagFrame) 3}
    foreach ($filter in 'hub-assumed','hub-skipped') {
        Invoke-CheckoutClick $filter
        Wait-CheckoutCondition "$filter includes the dual marker" {Test-EditableFlagRows (Read-FlagFrame) 2}
    }
    Invoke-CheckoutClick 'hub-all'
    Find-FlaggedPath '中文 [1]' 3
    $hidden = Get-FixtureIndexHash
    Invoke-CheckoutStep 'review-index-flag' 'index-review-ready'
    Test-CheckoutValue (Get-FixtureIndexHash) $hidden 'content review did not refresh the index'
    Wait-CheckoutCondition 'reviewed index entry ready to restore' {Test-EditableFlagRows (Read-FlagFrame) 1}
    Invoke-CheckoutStep 'restore-index-flag' 'plan-ready'
    $null = Invoke-CheckoutGit @('update-index','--no-skip-worktree','--','manual')
    $external = Get-FixtureIndexHash
    Confirm-Checkout 'write-error'
    Test-CheckoutValue (Get-FixtureIndexHash) $external 'other flag change revoked confirmation'
    $null = Invoke-CheckoutGit @('update-index','--skip-worktree','--','manual')
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout
    Test-CheckoutValue (Get-FixtureFlag $name) 'H' 'restore exposed the local edit'
    Test-CheckoutValue (Invoke-CheckoutGit @('cat-file','blob',":$name")) 'base' 'restore did not stage the edit'
    Test-CheckoutValue ([IO.File]::ReadAllText($working)) 'late' 'restore preserved the editor save'
    Open-FlagManager
    Find-FlaggedPath 'both' 2
    Invoke-CheckoutStep 'restore-index-flag' 'plan-ready'
    Confirm-Checkout
    Test-CheckoutValue (Get-FixtureFlag 'both') 'H' 'both reviewed flags cleared together'
    Test-CheckoutValue (Get-FixtureFlag 'manual') 'S' 'unselected skip-worktree preserved'

    $main = Get-FixtureIndexHash
    Invoke-CheckoutClick 'side-group-0'
    Invoke-CheckoutStep 'wt-1' 'history-complete' -Double
    Open-FlagManager
    Wait-CheckoutCondition 'sparse checkout allows inspection only' {
        $v=Read-FlagFrame
        (Test-FlagPage $v) -and $v.Contains('index-flags-protected') -and !$v.Contains('restore-index-flag')
    }
    Invoke-CheckoutStep 'review-index-flag' 'index-review-ready'
    Test-CheckoutValue (Get-FixtureIndexHash $linked) $sparse 'sparse index unchanged by inspection'
    Test-CheckoutValue ([IO.File]::Exists("$linked\outside\data")) 'False' 'sparse paths stayed absent'
    Close-FlagManager
    Invoke-CheckoutClick 'tab-0'
    Wait-CheckoutCondition 'original checkout active' { $probe.Title.Contains('中文 仓库') }
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '3' 'only three authorized index operations'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '2' 'two stale operations rejected'
    Restart-CheckoutReadOnly
    Open-FlagManager
    Wait-CheckoutCondition 'read-only session can inspect but cannot restore' {
        $v=Read-FlagFrame
        (Test-FlagPage $v) -and !$v.Contains('restore-index-flag')
    }
    Invoke-CheckoutStep 'review-index-flag' 'index-review-ready'
    Close-FlagManager
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick 'file-0' -Secondary
    Wait-CheckoutCondition 'file menu omits assume-unchanged in read-only mode' {
        $v=Read-FlagFrame
        $v.Contains('copy-relative') -and !$v.Contains('file-assume')
    }
    $probe.Key(27)
    Test-CheckoutValue (Get-FixtureIndexHash) $main 'read-only session preserved original index bytes'
    Test-CheckoutValue (Get-FixtureIndexHash $linked) $sparse 'read-only session preserved linked index bytes'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'no writes in read-only session'
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Index flag window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks with linked, sparse and read-only index protection."
