#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=60
)

# All input is sent to the copied program on its own private desktop.
# Existing linked-open additionally exercises an independent clone moved
# under the original checkout path. Pinned-branches covers held filters.
. "$PSScriptRoot\checkout-probe.ps1" -Suite sidebar-gestures -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
. "$PSScriptRoot\history-probe.ps1"
$session="$run\data\session.json"
$groups='side-group-0','side-group-1','side-group-2','side-group-3'

function Start-SidebarWindow([string]$Phase,[switch]$ReadOnly) {
    $script:layout="$run\$Phase.layout.json"
    $script:events="$run\$Phase.events.tsv"
    $script:history="$run\$Phase.history.jsonl"
    $launch=New-CheckoutProcess $exe
    $launch.Environment['REVGROVE_DATA_DIR']="$run\data"
    $launch.Environment['REVGROVE_UI_LAYOUT']=$layout
    $launch.Environment['REVGROVE_TIMINGS']=$events
    $launch.Environment['REVGROVE_HISTORY_TRACE']=$history
    $launch.Environment['GIT_ALLOW_PROTOCOL']=''
    $probe.Start($launch,$repo,$ReadOnly.IsPresent)
    Wait-CheckoutCondition "$Phase checkout opened" { (Get-CheckoutCount 'history-complete') -ge 1 }
    $scale=$probe.PixelScale()
    $probe.Resize([int](1270*$scale),[int](930*$scale))
}

function Wait-Sidebar([string]$Label,[string[]]$Present,[string[]]$Absent=@()) {
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $Present -Absent ($Absent+@('plan-cancel','close-hub','dismiss-palette'))
    $report.Checks.Add($Label)
}

function Get-SidebarRef([string]$FullName) {
    $names=Invoke-CheckoutGit @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/remotes','refs/tags')
    $index=[Array]::IndexOf(($names -split '\r?\n'),$FullName)
    if ($index -lt 0) {throw "Missing $FullName"}
    return "ref-$index"
}

function Test-FoldedSidebar([string]$Label) {
    Wait-Sidebar $Label $groups @('wt-0','wt-1','ref-0','ref-folder-2','ref-folder-3','side-clear')
    $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
    $visible=@($frame.Keys -cmatch '^(wt|ref|ref-folder)-\d+$')
    Test-CheckoutValue $visible.Count '0' "$Label has no visible worktree, ref or directory"
}

function Test-SelectedTree([int]$Index) {
    Wait-Sidebar "worktree $Index selected" @("wt-$Index",'side-tree-selected') @('tab-1')
    $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
    Test-CheckoutValue ($frame['side-tree-selected'] -join ',') ($frame["wt-$Index"] -join ',') 'selection matches the painted worktree'
    Test-CheckoutValue (Get-CheckoutCount 'worktree-open-verified') '0' 'a single click did not open anything'
    Test-CheckoutValue (Get-CheckoutCount 'worktree-open-rejected') '0' 'a single click did not attempt navigation'
}

function Wait-TreeTabs([int]$Selected,[int]$Count) {
    Wait-CheckoutCondition "exact checkout paths in $Count tabs, selected $Selected" {
        $space=([RevGroveProbe]::ReadShared($session)|ConvertFrom-Json -AsHashtable).library.spaces[0]
        $space.tabs.Count -eq $Count -and $space.selected -eq $Selected -and
            [IO.Path]::GetFullPath($space.tabs[0]) -ceq $repo -and
            ($Count -eq 1 -or [IO.Path]::GetFullPath($space.tabs[1]) -ceq $linked)
    }
}

function Invoke-SidebarRefresh {
    $before=Get-CheckoutCount 'history-complete'
    $probe.Key(116)
    Wait-CheckoutCondition 'F5 finished reading history' { (Get-CheckoutCount 'history-complete') -gt $before }
}

function Test-SidebarJump([string]$Button,[string]$Tip,[switch]$Double) {
    $before=[RevGroveProbe]::ReadRecords($history).Count
    Invoke-CheckoutClick $Button -Double:$Double
    Wait-CheckoutCondition "$Button selected the exact remote tip" {
        $moves=@([RevGroveProbe]::ReadRecords($history)|Select-Object -Skip $before|ConvertFrom-Json|Where-Object event -eq 'jump')
        $moves.Count -eq 1 -and $moves[0].selected -ceq $Tip -and !$moves[0].compared
    }
    Test-CheckoutValue (Get-CheckoutCount 'auto-track-start') '0' 'navigation did not trigger branch creation'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'navigation caused no writes'
}

function Invoke-SidebarTrack([string]$Name,[string]$Tip,[int]$Ordinal) {
    $remote="refs/remotes/origin/$Name"
    $button=Get-SidebarRef $remote
    $before=Get-CheckoutCount 'history-complete'
    Invoke-CheckoutStep $button 'auto-track-start' -Double
    Wait-CheckoutCondition "$Name created and checkout refreshed" {
        if ((Get-CheckoutCount 'write-error') -or (Get-CheckoutCount 'auto-branch-rejected')) {
            throw "Tracking failed for $Name. See $run"
        }
        (Get-CheckoutCount 'write-ok') -eq $Ordinal -and (Get-CheckoutCount 'history-complete') -gt $before
    }
    Test-CheckoutValue (Get-CheckoutCount 'auto-track-start') $Ordinal 'one tracking request per double click'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',"refs/heads/$Name")) $Tip 'exact tracked commit'
    Test-CheckoutValue (Invoke-CheckoutGit @('for-each-ref','--format=%(upstream)',"refs/heads/$Name")) $remote 'exact configured upstream'
}

try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','team/dev/current')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Sidebar Fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','sidebar@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $file=Join-Path $repo 'seed.txt'
    foreach ($value in 'base','tip') {
        [IO.File]::WriteAllText($file,$value)
        $null=Invoke-CheckoutGit @('add','--','seed.txt')
        $null=Invoke-CheckoutGit @('commit','-qm',$value)
    }
    $tip=Invoke-CheckoutGit @('rev-parse','HEAD')
    $base=Invoke-CheckoutGit @('rev-parse','HEAD^')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','linked-topic','--',$linked,'HEAD')
    $null=Invoke-CheckoutGit @('remote','add','origin',"$sample\uncontacted")
    $null=Invoke-CheckoutGit @('update-ref','refs/remotes/origin/tracked/clean',$base)
    $null=Invoke-CheckoutGit @('update-ref','refs/remotes/origin/tracked/dirty',$tip)
    $null=Invoke-CheckoutGit @('update-ref','refs/remotes/origin/tracked/readonly',$tip)
    $current=Get-SidebarRef 'refs/heads/team/dev/current'
    $clean=Get-SidebarRef 'refs/remotes/origin/tracked/clean'
    $dirty=Get-SidebarRef 'refs/remotes/origin/tracked/dirty'
    $beforeHeads=Invoke-CheckoutGit @('show-ref','--heads')
    Start-SidebarWindow 'writable'
    Test-FoldedSidebar 'first checkout'
    Invoke-CheckoutClick 'side-group-0'
    Wait-Sidebar 'worktrees explicitly expanded' @('wt-0','wt-1') @('side-tree-selected','tab-1')
    Invoke-CheckoutClick 'wt-1'
    Test-SelectedTree 1
    Wait-TreeTabs 0 1
    Invoke-CheckoutClick 'wt-0'
    Test-SelectedTree 0

    # Hold the second press of a real double click across F5. The old
    # mouse-up must not activate even the same path after a refresh.
    $point=Get-CheckoutRegion 'wt-1'
    $probe.Click($point[0],$point[1],$false)
    [Threading.Thread]::Sleep(50)
    $probe.Pointer(0x200,$point[0],$point[1],0)
    $probe.Pointer(0x201,$point[0],$point[1],1)
    try {
        Invoke-SidebarRefresh
        Wait-Sidebar 'refresh kept expanded worktrees' @('wt-0','wt-1') @('tab-1','side-tree-selected')
        Test-CheckoutValue ((Get-CheckoutRegion 'wt-1') -join ',') ($point -join ',') 'same row under held pointer'
    } finally { $probe.Pointer(0x202,$point[0],$point[1],0) }
    $report.Clicks.Add('wt-1 hold second press across F5')
    Wait-Sidebar 'old release did not select the refreshed row' @('wt-0','wt-1') @('tab-1','side-tree-selected')
    Invoke-CheckoutClick 'wt-0'
    Test-SelectedTree 0
    Invoke-CheckoutStep 'wt-1' 'worktree-open-verified' -Double
    Wait-CheckoutCondition 'linked checkout loaded' { (Get-CheckoutCount 'history-complete') -ge 3 }
    Wait-TreeTabs 1 2
    Test-FoldedSidebar 'new linked tab'
    Invoke-CheckoutClick 'tab-0'
    Wait-Sidebar 'main retained expansion' @('wt-1','tab-1') @('tab-2')
    Invoke-CheckoutClick 'wt-1'
    Wait-Sidebar 'existing sibling only selected by a single click' @('side-tree-selected','wt-1') @('tab-2')
    Wait-TreeTabs 0 2
    Test-CheckoutValue (Get-CheckoutCount 'worktree-open-verified') '1' 'single click did not activate an existing tab'
    $probe.Key(13)
    Wait-CheckoutCondition 'Enter reused the sibling' { (Get-CheckoutCount 'worktree-open-verified') -eq 2 }
    Wait-TreeTabs 1 2
    Invoke-CheckoutClick 'tab-0'
    Invoke-CheckoutStep 'wt-1' 'worktree-open-verified' -Double
    Wait-TreeTabs 1 2
    Test-CheckoutValue (Get-CheckoutCount 'worktree-open-verified') '3' 'double click reused the existing tab exactly once'
    Invoke-CheckoutClick 'tab-0'
    Wait-Sidebar 'back in main' @('wt-1','side-group-1') @('tab-2')
    Invoke-CheckoutClick 'side-group-0'
    Wait-Sidebar 'worktrees folded before choosing the relocated local header' @('tab-current-0','side-group-1') @('wt-0','wt-1')
    Invoke-CheckoutClick 'side-group-1'
    Wait-Sidebar 'local team directory folded' @('ref-0','ref-folder-2') @('ref-folder-3',$current)
    if ((Get-CheckoutRegion 'ref-folder-2')[1] -ge (Get-CheckoutRegion 'ref-0')[1]) {
        throw 'Local folder must be above the plain branch'
    }
    Invoke-CheckoutClick 'ref-folder-2'
    Wait-Sidebar 'nested dev directory folded' @('ref-folder-3') @($current)
    Invoke-CheckoutClick 'side-filter'
    Send-CheckoutFieldText 'side-filter' 'side-flat' 'tracked/clean'
    Wait-Sidebar 'search bypasses closed remote group and folders' @('side-clear',$clean) @('ref-folder-2','ref-folder-3',$current,$dirty)
    Invoke-CheckoutClick 'side-clear'
    Wait-Sidebar 'clearing search restores manual choices' @('ref-folder-2','ref-folder-3') @('side-clear',$current,$clean)
    Invoke-CheckoutClick 'history-head'
    Wait-Sidebar 'HEAD expands exact current ancestors' @($current,'side-current-selected') @($clean,'wt-0')
    Invoke-SidebarRefresh
    Wait-Sidebar 'F5 retains explicit local expansion' @($current,'ref-folder-2','ref-folder-3') @($clean,'wt-0')
    Invoke-CheckoutClick 'side-group-1'
    Wait-Sidebar 'local rows folded before choosing the relocated remote header' @('side-group-2') @($current,'ref-0','ref-folder-2','ref-folder-3')
    Invoke-CheckoutClick 'side-group-2'
    Wait-Sidebar 'remote root folded' @('ref-folder-3') @('ref-folder-4',$clean,$dirty)
    Invoke-CheckoutClick 'ref-folder-3'
    Wait-Sidebar 'nested remote directory folded' @('ref-folder-4') @($clean,$dirty)
    Invoke-CheckoutClick 'ref-folder-4'
    Wait-Sidebar 'remote leaves opened explicitly' @($clean,$dirty) @($current,'wt-0')

    Test-SidebarJump $clean $base
    Test-SidebarJump $dirty $tip
    Test-CheckoutValue (Invoke-CheckoutGit @('show-ref','--heads')) $beforeHeads 'navigation preserved all branches'
    Invoke-SidebarTrack 'tracked/clean' $base 1
    Test-CheckoutValue (Invoke-CheckoutGit @('symbolic-ref','HEAD')) 'refs/heads/tracked/clean' 'clean checkout switched to tracked branch'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'base' 'checkout updated tracked bytes'
    $dirty=Get-SidebarRef 'refs/remotes/origin/tracked/dirty'
    [IO.File]::WriteAllText($file,'unsaved')
    $index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
    Invoke-SidebarRefresh
    Wait-Sidebar 'refreshed remote IDs visible' @($dirty,'side-group-2') @('side-clear')
    Invoke-SidebarTrack 'tracked/dirty' $tip 2
    Test-CheckoutValue (Invoke-CheckoutGit @('symbolic-ref','HEAD')) 'refs/heads/tracked/clean' 'dirty checkout stayed on original branch'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $base 'dirty HEAD unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$repo\.git\index").Hash $index 'dirty index unchanged'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'unsaved' 'unsaved changes preserved'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')) $tip 'sibling unchanged'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '2' 'only two successful writes'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '0' 'no failed or duplicate write attempts'
    $report.MainExitCode=Close-CheckoutPhase 'writable'
    $probe.Dispose()
    $probe=[RevGroveProbe]::new()

    $readonlyButton=Get-SidebarRef 'refs/remotes/origin/tracked/readonly'
    $heads=Invoke-CheckoutGit @('show-ref','--heads')
    $config=(Get-FileHash -LiteralPath "$repo\.git\config").Hash
    $profileHash=(Get-FileHash -LiteralPath $session).Hash
    Start-SidebarWindow 'readonly' -ReadOnly
    Test-FoldedSidebar 'restored checkout'
    Invoke-CheckoutClick 'side-filter'
    Send-CheckoutFieldText 'side-filter' 'side-flat' 'tracked/readonly'
    Wait-Sidebar 'read-only result' @($readonlyButton,'side-clear','window-mode') @('add-worktree','side-branch',"add-linked-$($readonlyButton.Substring(4))")
    Test-SidebarJump $readonlyButton $tip -Double
    $report.ExitCode=Close-CheckoutPhase 'readonly'
    Test-CheckoutValue (Get-CheckoutCount 'auto-track-start') '0' 'read-only window never requested automatic tracking'
    Test-CheckoutValue (Invoke-CheckoutGit @('show-ref','--heads')) $heads 'read-only refs unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$repo\.git\config").Hash $config 'read-only upstream configuration unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath $session).Hash $profileHash 'read-only profile unchanged'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Sidebar checks did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks for sidebar folding, worktree selection, validated navigation and remote tracking."
