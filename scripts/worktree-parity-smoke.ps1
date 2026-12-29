#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite worktree-parity -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

function Get-FixtureTreeIndex([string] $Folder) {
    $list = Invoke-CheckoutGit @('worktree','list','--porcelain')
    $paths = @($list -split '\r?\n' | Where-Object { $_.StartsWith('worktree ') } | ForEach-Object {
        [IO.Path]::GetFullPath($_.Substring(9))
    })
    $idx = [Array]::IndexOf($paths,[IO.Path]::GetFullPath($Folder))
    if ($idx -lt 0) { throw "Expected a registered worktree at $Folder" }
    return $idx
}
function Test-FixtureTree([string] $Path, [string] $Branch, [string] $Target) {
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$Path,'branch','--show-current')) $Branch "branch $Path"
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$Path,'rev-parse','HEAD')) $Target "target $Path"
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$Path,'status','--porcelain')) '' "clean tree $Path"
}
function Test-OnlyRow([string] $Label) {
    Wait-CheckoutCondition $Label {
        $frame = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $frame['hub-row-0'] -and !$frame['hub-row-1'] -and !$frame['plan-cancel']
    }
}
function Get-ParityBranchControls {
    param(
        [string]$Label,
        [int]$Rows,
        [ValidateSet('Single','Batch','Picked')][string]$Stage='Single',
        [switch]$Focused
    )
    # A frame can include the underlying manager while a plan covers it.
    # Scope changes, entering batch mode and Select All each replace controls.
    $show = @('hub-filter','hub-free','hub-occupied','close-hub','hub-selected-0')
    $hide = @('plan-cancel','plan-confirm','plan-preview','plan-retry','plan-field-0',"hub-row-$Rows")
    for ($n=0; $n -lt $Rows; $n++) { $show += "hub-row-$n" }
    if ($Stage -eq 'Single') {
        $show += 'branches-batch'
        $hide += 'branches-all','branches-finish','branches-preview'
    } else {
        $show += 'branches-all','branches-finish'
        $hide += 'branches-batch'
        if ($Stage -eq 'Picked') { $show += 'branches-preview' } else { $hide += 'branches-preview' }
    }
    if (!$Focused) { $hide += 'text-input-ready' }
    $sampled = @{ Last=''; Boxes=$null }
    Wait-CheckoutCondition $Label {
        $previous = $sampled.Last
        $sampled.Last = ''
        $frame = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        foreach ($key in $hide) { if ($frame.Contains($key)) { return $false } }
        $boxes = [ordered]@{}
        foreach ($key in $show) {
            $box = $frame[$key]
            if (!$box -or $box.Count -ne 4 -or $box[2] -lt 4 -or $box[3] -lt 4) { return $false }
            $boxes[$key] = $box
        }
        if ($Focused) {
            # Wait for the painted input handler inside this field, allowing
            # for independent DIP rounding of each center and dimension.
            $field = $boxes['hub-filter']
            $inputBox = $frame['text-input-ready']
            if (!$inputBox -or $inputBox.Count -ne 4 -or $inputBox[2] -lt 4 -or $inputBox[3] -lt 4 -or
                2*[Math]::Abs($field[0]-$inputBox[0])+$inputBox[2] -gt $field[2]+2 -or
                2*[Math]::Abs($field[1]-$inputBox[1])+$inputBox[3] -gt $field[3]+2) {return $false}
            $boxes['text-input-ready'] = $inputBox
        }
        $sampled.Last = $boxes | ConvertTo-Json -Compress
        if ($previous -cne $sampled.Last) {return $false}
        $sampled.Boxes = $boxes
        return $true
    }
    $report.BranchFrames.Add([ordered]@{ Step=$Label; Controls=$sampled.Boxes })
    return $sampled.Boxes
}
function Invoke-ParityBranchClick([Collections.IDictionary]$Controls,[string]$Name) {
    $box = $Controls[$Name]
    if (!$box) {throw "Missing $Name in the checked branch frame."}
    # Dispatch once against the exact frame that passed the checks.
    $probe.Click($box[0],$box[1],$false)
    $report.Clicks.Add($Name)
}
function Wait-ParityBranchPreview([string]$Label) {
    Wait-CheckoutCondition $Label {
        $frame = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $frame['plan-confirm'] -and $frame['plan-cancel'] -and $frame['delete-target-0'] -and
            $frame['delete-target-1'] -and !$frame['delete-target-2'] -and !$frame['plan-retry']
    }
}
function Open-FixtureRemote {
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    Invoke-CheckoutClick 'hub-remote'
    Test-OnlyRow 'only the exact remote ref is visible'
}
function Get-TreeGeometry($LayoutFrame) {
    # Disabled and enabled controls occupy the same slot. The first edit
    # slot is either Lock or Unlock; use the same name for its geometry.
    $boxes = foreach ($key in 'tree-open','tree-explorer','tree-branch','tree-jump','tree-compare','copy-tree-path','tree-lock') {
        $box = $LayoutFrame[$key] ?? $LayoutFrame["$key-disabled"]
        if (!$box -and $key -eq 'tree-lock') { $box = $LayoutFrame['tree-unlock'] ?? $LayoutFrame['tree-unlock-disabled'] }
        if (!$box -or $box[2] -lt 4 -or $box[3] -lt 4) { throw "Missing painted slot $key" }
        "$key=$($box -join ',')"
    }
    return $boxes -join '|'
}
function Get-TreePaint([int] $Index, [string] $State, [string] $Policy) {
    $mark = "tree-$State-$Index"
    $sampled = [ordered]@{Marker=$mark;Policy=$Policy;Checking=$null;Final=$null}
    $report.TreeFrames.Add($sampled)
    $writes = 'tree-lock','tree-unlock','tree-move','tree-remove'
    $expected = switch ($Policy) {
        'Edit' { 'tree-lock,tree-move,tree-remove' }
        'Protect' { 'tree-lock' }
        'Unlock' { 'tree-unlock' }
        'Blocked' { '' }
        default { throw "Unknown worktree policy $Policy" }
    }
    # A status event can precede paint. Read the complete geometry and the
    # selected worktree's status marker from one atomic layout snapshot.
    Wait-CheckoutCondition "painted $mark with $Policy controls" {
        $frame = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if ($frame["tree-checking-$Index"]) {
            if ($writes | Where-Object { $frame[$_] }) { throw 'Write target exposed during validation.' }
            $sampled.Checking = Get-TreeGeometry $frame
        }
        if (!$frame[$mark]) { return $false }
        $actual = ($writes | Where-Object { $frame[$_] }) -join ','
        if ($actual -cne $expected) { throw "Wrong controls for $mark ($actual)" }
        $online = $State -in 'upstream','ready'
        if ([bool]$frame['tree-open'] -ne $online -or [bool]$frame['tree-explorer'] -ne $online) {
            throw "Wrong directory actions for $mark"
        }
        $sampled.Final = Get-TreeGeometry $frame
        return $true
    }
    if ($sampled.Checking) {
        Test-CheckoutValue $sampled.Final $sampled.Checking "no action drift while painting $mark"
    }
    return $sampled.Final
}
function Get-TreePreviewControls([Collections.IDictionary]$Frame, [int]$Index) {
    # The editor, the pending request and the approval all have a Cancel
    # button, but its location and dialog identity can change between them.
    if (!$Frame["tree-missing-$Index"] -or !$Frame['tree-lock-disabled'] -or
        $Frame['text-input-ready'] -or $Frame['plan-preview'] -or $Frame['plan-field-0']) {return $null}
    $rects=[ordered]@{}
    foreach ($key in 'plan-back','plan-confirm','plan-cancel') {
        $v=$Frame[$key]
        if (!$v -or $v.Count -ne 4 -or $v[2] -lt 4 -or $v[3] -lt 4){return $null}
        $rects[$key]=$v
    }
    return $rects
}
function Close-OfflineLockPreview([int]$Index) {
    $before=Get-CheckoutCount 'plan-confirmed'
    $sampled=@{Last=''}
    Wait-CheckoutCondition 'offline lock approval and Cancel painted together' {
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $rects=Get-TreePreviewControls $frame $Index
        if (!$rects) {$sampled.Last='';return $false}
        $signature=$rects | ConvertTo-Json -Compress
        if ($sampled.Last -cne $signature) {$sampled.Last=$signature;return $false}
        $sampled.Boxes=$rects
        return $true
    }
    $report.OfflineLockPreview=$sampled.Boxes
    $b=$sampled.Boxes['plan-cancel']
    $probe.Click($b[0],$b[1],$false)
    $report.Clicks.Add('plan-cancel')
    # reload-hub remains visible behind a modal. Require the correct
    # worktree's enabled action to return before replacing the fixture.
    Wait-CheckoutCondition 'lock preview dismissed and original tree action restored' {
        $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $frame['reload-hub'] -and $frame["tree-missing-$Index"] -and $frame['tree-lock'] -and
            !$frame['plan-cancel'] -and !$frame['plan-preview'] -and !$frame['plan-confirm'] -and !$frame['plan-back']
    }
    Test-CheckoutValue (Get-CheckoutCount 'plan-confirmed') $before 'cancelling never submitted the lock plan'
}
function Move-TreeFixture([string] $From, [string] $To) {
    foreach ($path in $From,$To) {
        if ($path -cnotin @($localTree,$trackedTree,$held,$other) -or
            [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($path)) -cne $parent) {
            throw 'Unexpected worktree fixture path.'
        }
    }
    [IO.Directory]::Move($From,$To)
}
$report.TreeFrames = [Collections.Generic.List[object]]::new()
$report.BranchFrames = [Collections.Generic.List[object]]::new()
try {
    $null = Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Worktree Test')
    $null = Invoke-CheckoutGit @('config','--local','user.email','worktree@example.invalid')
    $file = Join-Path $repo 'tracked'
    [IO.File]::WriteAllText($file,'base')
    $null = Invoke-CheckoutGit @('add','--','tracked')
    $null = Invoke-CheckoutGit @('commit','-q','-m','base')
    $base = Invoke-CheckoutGit @('rev-parse','HEAD')
    foreach ($name in 'a-local','cleanup/甲','cleanup/乙','spare') {
        $null = Invoke-CheckoutGit @('branch',$name)
    }
    $null = Invoke-CheckoutGit @('tag','-a','-m','original','release/一')
    $remote = 'refs/remotes/origin/feature/中文'
    $null = Invoke-CheckoutGit @('remote','add','origin',"$sample\offline")
    $null = Invoke-CheckoutGit @('update-ref',$remote,$base)
    [IO.File]::WriteAllText($file,'tip')
    $null = Invoke-CheckoutGit @('commit','-q','-am','main tip')
    $tip = Invoke-CheckoutGit @('rev-parse','HEAD')
    [IO.File]::WriteAllText($file,'uncommitted')
    $parent = Join-Path $sample '中文 仓库-worktrees'
    $localTree = Join-Path $parent 'a-local'
    $trackedTree = Join-Path $parent 'feature-中文'
    $held = Join-Path $parent 'temporarily-offline'
    $other = Join-Path $parent 'unrelated-owner'
    $tagTree = Join-Path $parent 'release-一'
    $copyTree = Join-Path $sample '自定义 路径'
    Start-CheckoutWindow
    $probe.Resize(1330,960)

    # Click the sidebar shortcut; the suggested destination must remain a
    # suggestion until the plan itself is explicitly accepted.
    Invoke-CheckoutClick 'side-group-1'
    Invoke-CheckoutClick 'add-linked-0'
    Invoke-CheckoutStep 'plan-preview' 'plan-ready'
    Test-CheckoutValue ([IO.Directory]::Exists($parent)) 'False' 'preview did not create the parent'
    Confirm-Checkout
    Test-FixtureTree $localTree 'a-local' $base
    Open-CheckoutBranch 'refs/heads/a-local'
    Wait-CheckoutCondition 'occupied branch opens its existing checkout' {
        (Get-CheckoutRegion 'open-occupied') -and !(Get-CheckoutRegion 'ref-switch') -and !(Get-CheckoutRegion 'ref-worktree')
    }
    Invoke-CheckoutStep 'ref-tree-details' 'tree-detail-ready'
    $localIndex = Get-FixtureTreeIndex $localTree
    $localFrame = Get-TreePaint $localIndex 'ready' 'Edit'
    $null = Invoke-CheckoutGit @('-C',$sample,'clone','-q','--no-local','--no-recurse-submodules','--branch','a-local','--',$repo,$other)
    $indexHash = (Get-FileHash -LiteralPath "$other\.git\index").Hash
    Move-TreeFixture $localTree $held
    try {
        Invoke-CheckoutStep 'reload-hub' 'tree-detail-ready'
        Test-CheckoutValue (Get-TreePaint $localIndex 'missing' 'Protect') $localFrame 'offline protection stays in place'
        Invoke-CheckoutClick 'tree-lock'
        Send-CheckoutFieldText 'plan-field-0' 'plan-preview' '离线保护预览'
        Invoke-CheckoutStep 'plan-preview' 'plan-ready'
        Close-OfflineLockPreview $localIndex
        Move-TreeFixture $other $localTree
        try {
            Invoke-CheckoutStep 'reload-hub' 'tree-detail-ready'
            Test-CheckoutValue (Get-TreePaint $localIndex 'unavailable' 'Blocked') $localFrame 'replacement cannot expose another write target'
            Invoke-CheckoutClick 'tree-lock-disabled'
            Test-CheckoutValue ([bool](Get-CheckoutRegion 'plan-cancel')) 'False' 'disabled lock did not open a plan'
            Test-CheckoutValue (Get-FileHash -LiteralPath "$localTree\.git\index").Hash $indexHash 'same-name unrelated index unchanged'
        } finally { Move-TreeFixture $localTree $other }
    } finally { Move-TreeFixture $held $localTree }
    Invoke-CheckoutStep 'reload-hub' 'tree-detail-ready'
    Test-CheckoutValue (Get-TreePaint $localIndex 'ready' 'Edit') $localFrame 'exact checkout recovered in place'
    Invoke-CheckoutStep 'tree-branch' 'refs-ready'
    Invoke-CheckoutClick 'branch-description'
    Send-CheckoutFieldText 'plan-field-0' 'plan-preview' '共享的工作树说明'
    $probe.Key(13)
    Send-CheckoutFieldText 'plan-field-0' 'plan-preview' '第二行'
    Invoke-CheckoutStep 'plan-preview' 'plan-ready'
    Confirm-Checkout
    $note = '共享的工作树说明' + [char]10 + '第二行'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$localTree,'config','--local','branch.a-local.description')) $note 'multiline description shared with linked checkout'
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    Invoke-CheckoutClick 'hub-filter'
    Send-CheckoutFieldText 'hub-filter' 'branches-batch' '工作树说明'
    Test-OnlyRow 'description locates a single local branch'
    Invoke-CheckoutClick 'branch-description'
    Invoke-CheckoutClick 'description-clear'
    Invoke-CheckoutStep 'plan-preview' 'plan-ready'
    Confirm-Checkout
    Test-CheckoutValue ((Invoke-CheckoutGit @('config','--local','--name-only','--list')).Contains('branch.a-local.description')) 'False' 'cleared only the description key'

    Open-FixtureRemote
    Invoke-CheckoutClick 'track-worktree'
    Invoke-CheckoutStep 'plan-preview' 'plan-ready'
    $null = Invoke-CheckoutGit @('remote','set-url','origin',"$sample\second offline path")
    Confirm-Checkout 'write-error'
    Test-CheckoutValue ([IO.Directory]::Exists($trackedTree)) 'False' 'changed upstream rejected'
    Test-CheckoutValue (Invoke-CheckoutGit @('branch','--list','feature/中文')) '' 'no branch created on stale preview'
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout
    Test-FixtureTree $trackedTree 'feature/中文' $base
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$trackedTree,'rev-parse','--symbolic-full-name','@{u}')) $remote 'exact upstream'
    $remoteIndex = Get-FixtureTreeIndex $trackedTree
    Open-FixtureRemote
    Invoke-CheckoutStep "ref-inspect-$remoteIndex" 'tree-detail-ready'
    $trackedFrame = Get-TreePaint $remoteIndex 'upstream' 'Edit'
    Invoke-CheckoutClick 'tree-lock'
    Send-CheckoutFieldText 'plan-field-0' 'plan-preview' '独立工作树'
    Invoke-CheckoutStep 'plan-preview' 'plan-ready'
    Confirm-Checkout
    Invoke-CheckoutStep 'manage-trees' 'trees-ready'
    Invoke-CheckoutClick 'hub-locked'
    Test-OnlyRow 'locked tree filter'
    Wait-CheckoutCondition 'only unlock is enabled' { (Get-CheckoutRegion 'tree-unlock') -and !(Get-CheckoutRegion 'tree-remove') }
    Test-CheckoutValue (Get-TreePaint $remoteIndex 'upstream' 'Unlock') $trackedFrame 'locking with a reason keeps the same action row'
    $mergeKey = 'branch.feature/中文.merge'
    $merge = Invoke-CheckoutGit @('config','--local','--get',$mergeKey)
    $null = Invoke-CheckoutGit @('config','--local','--unset',$mergeKey)
    try {
        Invoke-CheckoutStep 'reload-hub' 'tree-detail-ready'
        Test-CheckoutValue (Get-TreePaint $remoteIndex 'ready' 'Unlock') $trackedFrame 'removing the upstream leaves every slot in place'
    } finally { $null = Invoke-CheckoutGit @('config','--local',$mergeKey,$merge) }
    Move-TreeFixture $trackedTree $held
    try {
        Invoke-CheckoutStep 'reload-hub' 'tree-detail-ready'
        Test-CheckoutValue (Get-TreePaint $remoteIndex 'missing' 'Blocked') $trackedFrame 'offline locked checkout cannot be unlocked'
    } finally { Move-TreeFixture $held $trackedTree }
    Invoke-CheckoutStep 'reload-hub' 'tree-detail-ready'
    Test-CheckoutValue (Get-TreePaint $remoteIndex 'upstream' 'Unlock') $trackedFrame 'restored upstream and lock stay in place'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$trackedTree,'rev-parse','--symbolic-full-name','@{u}')) $remote 'fixture upstream restored exactly'
    Invoke-CheckoutClick 'close-hub'

    # Switch to the non-tracking mode while retaining the remote selection.
    Open-FixtureRemote
    Invoke-CheckoutClick 'track-worktree'
    Invoke-CheckoutClick 'source-remote'
    Send-CheckoutFieldText 'plan-field-0' 'plan-preview' $copyTree
    $probe.Key(9)
    $probe.Key(9)
    Send-CheckoutFieldText 'plan-field-2' 'plan-preview' '-copy'
    Invoke-CheckoutStep 'plan-preview' 'plan-ready'
    Confirm-Checkout
    Test-FixtureTree $copyTree 'feature/中文-copy' $base
    Test-CheckoutValue (Invoke-CheckoutGit @('for-each-ref','--format=%(upstream)','refs/heads/feature/中文-copy')) '' 'remote copy has no upstream'

    Invoke-CheckoutStep 'manage-tags' 'refs-ready'
    Invoke-CheckoutClick 'tag-worktree'
    Invoke-CheckoutStep 'plan-preview' 'plan-ready'
    $null = Invoke-CheckoutGit @('tag','-f','-a','-m','changed annotation','release/一',$base)
    Confirm-Checkout 'write-error'
    Test-CheckoutValue ([IO.Directory]::Exists($tagTree)) 'False' 'retagged object rejected even at the same commit'
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Confirm-Checkout
    Test-FixtureTree $tagTree '' $base
    $tagIndex = Get-FixtureTreeIndex $tagTree
    Invoke-CheckoutStep 'manage-trees' 'trees-ready'
    Invoke-CheckoutClick 'hub-detached'
    Test-OnlyRow 'detached tree filter'
    Wait-CheckoutCondition 'no branch action on a detached tree' { (Get-CheckoutRegion 'tree-jump') -and !(Get-CheckoutRegion 'tree-branch') }
    Invoke-CheckoutClick 'hub-prunable'
    Wait-CheckoutCondition 'healthy trees do not appear among stale registrations' { !(Get-CheckoutRegion 'hub-row-0') }
    Invoke-CheckoutStep 'hub-tags' 'refs-ready'
    Invoke-CheckoutStep "ref-linked-$tagIndex" 'history-complete'
    Invoke-CheckoutClick 'tab-0'

    # Select all free local branches, then hide one by query. Abort if any
    # reviewed branch changes, without deleting an earlier valid entry.
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    Invoke-CheckoutClick 'hub-occupied'
    $occupied = Get-ParityBranchControls 'main and the three attached linked trees' 4
    Invoke-ParityBranchClick $occupied 'hub-free'
    $free = Get-ParityBranchControls 'three unoccupied branches' 3
    Invoke-ParityBranchClick $free 'branches-batch'
    $batch = Get-ParityBranchControls 'batch opened with three visible rows and no picks' 3 Batch
    Invoke-ParityBranchClick $batch 'branches-all'
    $selected = Get-ParityBranchControls 'selection preview available before filtering' 3 Picked
    Invoke-ParityBranchClick $selected 'hub-filter'
    $null = Get-ParityBranchControls 'selected list and focused branch filter painted together' 3 Picked -Focused
    $probe.Text('cleanup/')
    $filtered = Get-ParityBranchControls 'hidden selected branch excluded' 2 Picked -Focused
    $offset = [RevGroveProbe]::ReadRecords($events).Count
    Invoke-ParityBranchClick $filtered 'branches-preview'
    Wait-CheckoutCondition 'branches-preview -> plan-ready' {
        $log = [RevGroveProbe]::ReadRecords($events)
        for ($i=$offset; $i -lt $log.Count; $i++) {
            $outcome = ($log[$i] -split [char]9)[-1]
            if ($outcome -ceq 'plan-ready') {return $true}
            if ($outcome -cin 'plan-rejected','plan-confirmed','write-ok','write-error') {
                throw "Unexpected $outcome during filtered branch preview. Inspect $run."
            }
        }
        return $false
    }
    Wait-ParityBranchPreview 'only two visible branches in the confirmation'
    $null = Invoke-CheckoutGit @('config','branch.cleanup/甲.description','external edit')
    Confirm-Checkout 'write-error'
    foreach ($ref in 'cleanup/甲','cleanup/乙','spare') {
        Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',"refs/heads/$ref")) $base "stale batch preserved $ref"
    }
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Wait-ParityBranchPreview 'fresh plan still excludes the hidden selection'
    Confirm-Checkout
    Test-CheckoutValue (Invoke-CheckoutGit @('for-each-ref','--format=%(refname)','refs/heads/cleanup/')) '' 'only reviewed branches deleted'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/heads/spare')) $base 'hidden selected branch retained'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $tip 'original HEAD unchanged'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) 'uncommitted' 'local edit untouched'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '8' 'only eight approved writes'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '3' 'three external changes invalidated confirmation'

    $configHash = (Get-FileHash -LiteralPath "$repo\.git\config").Hash
    Restart-CheckoutReadOnly
    Invoke-CheckoutClick 'side-group-1'
    Wait-CheckoutCondition 'read-only sidebar has no worktree creation action' { (Get-CheckoutRegion 'ref-0') -and !(Get-CheckoutRegion 'add-linked-0') }
    Open-CheckoutBranch 'refs/heads/a-local'
    Wait-CheckoutCondition 'read-only branch has navigation but no writes' {
        (Get-CheckoutRegion 'open-occupied') -and !(Get-CheckoutRegion 'branch-description') -and !(Get-CheckoutRegion 'branches-batch')
    }
    Invoke-CheckoutStep 'open-occupied' 'history-complete'
    Invoke-CheckoutStep 'manage-tags' 'refs-ready'
    Wait-CheckoutCondition 'read-only tag still links to detached tree' {
        (Get-CheckoutRegion "ref-linked-$tagIndex") -and !(Get-CheckoutRegion 'tag-worktree') -and !(Get-CheckoutRegion 'delete-tag')
    }
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'read-only session never wrote to Git'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$repo\.git\config").Hash $configHash 'read-only navigation preserved shared settings'
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Worktree window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks across ordinary and read-only windows."
