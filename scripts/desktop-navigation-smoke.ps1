#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int] $TimeoutSeconds=45
)
. "$PSScriptRoot\checkout-probe.ps1" -Suite desktop-navigation -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$profileFile=Join-Path $run 'data\session.json'
$history=Join-Path $run 'history.ndjson'
$paths=@($repo,$linked,(Join-Path $sample '校验分支'))
$aliases=@('设备 主线','设备 联调','设备 校验')

function Wait-NavigationTab([int] $Index) {
    Wait-CheckoutCondition "active tab $Index and painted history" {
        $probe.Title -and $probe.Title.StartsWith($aliases[$Index]) -and
            (Get-CheckoutRegion "tab-$Index") -and (Get-CheckoutRegion 'commit-1')
    }
}
function Wait-NavigationCommit([string] $Oid) {
    Wait-CheckoutCondition "selected $Oid on the original tab" {
        if (![IO.File]::Exists($history)) {return $false}
        $line=[RevGroveProbe]::ReadRecords($history) | Select-Object -Last 1
        $line -and ($line | ConvertFrom-Json).selected -ceq $Oid -and $probe.Title.StartsWith($aliases[0])
    }
}
function Send-NavigationSide([string] $Target,[switch] $Forward) {
    # Client coordinates in DIP. The probe checks the hidden child HWND and
    # handles DPI. Do not touch the interactive desktop, cursor or key state.
    Wait-CheckoutCondition "painted side button target $Target" {Get-CheckoutRegion $Target}
    $box=Get-CheckoutRegion $Target
    $button=if ($Forward) {0x20000} else {0x10000}
    $held=if ($Forward) {0x0040} else {0x0020}
    $probe.Pointer(0x200,$box[0],$box[1],0)
    $probe.Pointer(0x20B,$box[0],$box[1],($button -bor $held))
    $probe.Pointer(0x20C,$box[0],$box[1],$button)
    $report.Clicks.Add("XBUTTON $button on $Target")
}
function Test-NavigationBlocked([string] $Visible) {
    Wait-CheckoutCondition "opened $Visible" {Get-CheckoutRegion $Visible}
    Send-NavigationSide 'tab-0' -Forward
    [Threading.Thread]::Sleep(250)
    $probe.Observe()
    if (!$probe.Title.StartsWith($aliases[0]) -or !(Get-CheckoutRegion $Visible)) {
        throw "Side button escaped $Visible"
    }
    $report.Checks.Add("side button blocked by $Visible")
}
function Test-NavigationClean {
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'no successful writes'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '0' 'no failed writes'
    Test-CheckoutValue (Get-CheckoutCount 'plan-confirmed') '0' 'no confirmed writes'
    Test-CheckoutValue (Invoke-CheckoutGit @('show-ref')) $refs 'unchanged references'
    foreach ($path in $paths) {
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$path,'status','--porcelain')) '' "clean $path"
    }
}
function Open-NavigationPalette([string] $Query) {
    Invoke-CheckoutClick 'palette'
    Wait-CheckoutCondition 'palette ready to receive text' {Get-CheckoutRegion 'dismiss-palette'}
    $probe.Text($Query)
}
function Wait-NavigationRows([int] $Count,[bool] $Commands) {
    Wait-CheckoutCondition "$Count palette results, command button $Commands" {
        $view=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $view.Contains('dismiss-palette') -and $view.Contains('palette-commands') -eq $Commands -and
            ($Count -eq 0 -or $view.Contains("palette-row-$($Count-1)")) -and !$view.Contains("palette-row-$Count")
    }
}
function Close-NavigationPalette {
    $probe.Key(27)
    Wait-CheckoutCondition 'dismissed palette' {!(Get-CheckoutRegion 'dismiss-palette')}
}
function Test-NavigationCommands([switch] $ReadOnly) {
    Open-NavigationPalette '主线'
    # The only matching alias is the current tab, also in the catalog.
    Wait-NavigationRows 0 $true
    Invoke-CheckoutClick 'palette-commands'
    Wait-CheckoutCondition 'switched to commands' {
        (Get-CheckoutRegion 'palette-row-0') -and !(Get-CheckoutRegion 'palette-commands')
    }
    # Type without clicking the input. Both routes must restore field focus.
    if ($ReadOnly) {
        $probe.Text('BranchHere')
        Wait-CheckoutCondition 'complete command query reached the editor' {Get-CheckoutRegion 'palette-query-BranchHere'}
        Wait-NavigationRows 0 $false
        Close-NavigationPalette
    } else {
        $probe.Text('键盘快捷键')
        Wait-NavigationRows 1 $false
        $probe.Key(13)
        Wait-CheckoutCondition 'Enter opened shortcut settings' {Get-CheckoutRegion 'keys-sourcegit'}
        Invoke-CheckoutClick 'prefs-close'
    }
}
try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    foreach ($label in 'first','second') {
        [IO.File]::WriteAllText("$repo\seed.txt",$label)
        $null=Invoke-CheckoutGit @('add','--','seed.txt')
        $null=Invoke-CheckoutGit @('-c','user.name=Navigation','-c','user.email=test@example.invalid','commit','--no-gpg-sign','-qm',$label)
    }
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    $prior=Invoke-CheckoutGit @('rev-parse','HEAD^')
    foreach ($i in 1,2) {
        $null=Invoke-CheckoutGit @('worktree','add','-q','-b',"topic-$i",'--',$paths[$i],'HEAD')
    }
    $refs=Invoke-CheckoutGit @('show-ref')
    $items=@(foreach ($i in 0..2) {@{path=$paths[$i];alias=$aliases[$i];verified_root=$true}})
    $space=@{name='导航测试';repos=$items;tabs=$paths;fixed=@($repo);selected=0}
    @{schema=2;library=@{current=0;spaces=@($space)}} | ConvertTo-Json -Depth 8 |
        Set-Content -LiteralPath $profileFile -Encoding utf8NoBOM
    $app=New-CheckoutProcess $exe
    $app.Environment['REVGROVE_DATA_DIR']="$run\data"
    $app.Environment['REVGROVE_TIMINGS']=$events
    $app.Environment['REVGROVE_UI_LAYOUT']=$layout
    $app.Environment['REVGROVE_HISTORY_TRACE']=$history
    $probe.Start($app,'')
    Wait-NavigationTab 0
    Wait-NavigationCommit $head
    Invoke-CheckoutClick 'commit-1'
    Wait-NavigationCommit $prior
    Send-NavigationSide 'commit-0'
    Wait-NavigationCommit $head
    Send-NavigationSide 'commit-0' -Forward
    Wait-NavigationCommit $prior
    Open-NavigationPalette '设备'
    Wait-NavigationRows 3 $false
    Close-NavigationPalette

    Invoke-CheckoutClick 'preferences'
    Invoke-CheckoutClick 'shortcut-page'
    Invoke-CheckoutClick 'mouse-tabs'
    Invoke-CheckoutClick 'keys-sourcegit'
    Test-NavigationBlocked 'mouse-tabs'
    Invoke-CheckoutClick 'prefs-close'
    Invoke-CheckoutClick 'tab-0' -Secondary
    Test-NavigationBlocked 'tab-pin'
    $probe.Key(27)
    Invoke-CheckoutClick 'history-search-mode'
    Test-NavigationBlocked '全仓 ID'
    $probe.Key(27)
    Invoke-CheckoutClick 'history-search'
    Test-NavigationBlocked 'history-search'
    $probe.Text('first')
    Wait-CheckoutCondition 'text field retained its focus' {Get-CheckoutRegion 'history-clear'}
    $probe.Key(27)
    Wait-CheckoutCondition 'left the editor' {!(Get-CheckoutRegion 'history-clear')}
    Invoke-CheckoutClick 'palette'
    Test-NavigationBlocked 'dismiss-palette'
    $probe.Key(27)
    Wait-CheckoutCondition 'left the palette' {!(Get-CheckoutRegion 'dismiss-palette')}
    Send-NavigationSide 'commit-0'
    Wait-NavigationTab 2
    Send-NavigationSide 'commit-0'
    Wait-NavigationTab 1
    Send-NavigationSide 'tab-1' -Forward
    Wait-NavigationTab 2
    Send-NavigationSide 'commit-1' -Forward
    Wait-NavigationTab 0
    Test-NavigationCommands
    Open-NavigationPalette '设备'
    Wait-NavigationRows 2 $true
    $probe.Key(13)
    Wait-NavigationTab 1
    Open-NavigationPalette ':设备'
    Wait-NavigationRows 3 $false
    Close-NavigationPalette
    Open-NavigationPalette ':3'
    Wait-NavigationRows 1 $false
    $probe.Key(13)
    Wait-NavigationTab 2
    Invoke-CheckoutClick 'overview'
    Wait-CheckoutCondition 'overview active' {Get-CheckoutRegion 'catalog-search'}
    Open-NavigationPalette '设备'
    Wait-NavigationRows 3 $false
    $probe.Key(13)
    Wait-NavigationTab 0
    Test-NavigationClean

    Restart-CheckoutReadOnly
    Wait-NavigationTab 0
    $saved=Get-Content -LiteralPath $profileFile -Raw | ConvertFrom-Json
    Test-CheckoutValue $saved.choices.side_buttons 'Tabs' 'side button setting survived restart'
    Test-CheckoutValue $saved.choices.classic_keys 'True' 'keyboard profile survived restart'
    $savedPaths=@(foreach ($path in $saved.library.spaces[0].tabs) {[IO.Path]::GetFullPath($path)})
    Test-CheckoutValue ($savedPaths -join '|') ($paths -join '|') 'all three checkout paths in strip order'
    $digest=(Get-FileHash -LiteralPath $profileFile).Hash
    Wait-CheckoutCondition 'read-only mode' {(Get-CheckoutRegion 'window-mode') -and !(Get-CheckoutRegion 'connect-clone')}
    Test-NavigationCommands -ReadOnly
    Send-NavigationSide 'commit-1' -Forward
    Wait-NavigationTab 1
    Invoke-CheckoutClick 'preferences'
    Invoke-CheckoutClick 'shortcut-page'
    Invoke-CheckoutClick 'mouse-history'
    Invoke-CheckoutClick 'prefs-close'
    Test-NavigationClean
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Unexpected desktop navigation window exit'}
if ((Get-FileHash -LiteralPath $profileFile).Hash -cne $digest) {
    $report.Passed=$false
    $report.Failure='Read-only window changed the session'
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
    throw $report.Failure
}
Write-Host "PASS $($report.Checks.Count) checks for desktop navigation and linked worktrees"

# A staged checkout behind the catalog must not receive Commit. Reuse
# exactly the same searchable command before, during and after overview.
# Neither opening nor cancelling the dialog should change the repository.
$searchCommit=@('palette','expect=palette-input','text=>Commit','expect=palette-query-Commit','absent=palette-row-1')
$openCommit=$searchCommit+@('expect=palette-command-Commit','palette-command-Commit','expect=commit-message',
    'expect=cancel-action','cancel-action','absent=commit-message')
$goHome=@('overview','expect=catalog-search','absent=commit-0')
$blockedCommit=$searchCommit+@('absent=palette-command-Commit','absent=palette-row-0','key=13',
    'expect=palette-query-Commit','absent=commit-message','expect=catalog-search','key=27','absent=dismiss-palette')
$return=@('tab-0','expect=commit-0','absent=catalog-search')
$steps=@('size=1350x890','expect=commit-0','event=1,diff-ready')+$openCommit+$goHome+$blockedCommit+$return+$openCommit
$proof=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $steps -NoCapture -ReportDirectory
if ($proof -isnot [string] -or (Get-FileHash -LiteralPath "$proof\revgrove.exe").Hash -cne $report.SHA256) {
    throw 'Unexpected overview test image'
}
$seen=[IO.File]::ReadAllText("$proof\events.tsv")
if ($seen -match '\t(?:write-ok|write-error|plan-confirmed)') {throw 'Overview probe must never run a write'}
$fixture=Join-Path $proof 'main'
if ((Invoke-CheckoutGit @('-C',$fixture,'log','-1','--format=%s')) -cne 'Initial UI fixture' -or
    (Invoke-CheckoutGit @('-C',$fixture,'diff','--cached','--name-only')) -cne 'main.rs') {
    throw 'Unexpected changes in the staged checkout'
}
Write-Host 'PASS Commit is selectable only with a visible staged checkout. Dialog cancellation preserves the sample.'
