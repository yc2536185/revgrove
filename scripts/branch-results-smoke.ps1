#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite branch-results -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds

$lock = Join-Path $repo '.git\refs\heads\cleanup\01.lock'
$savedLock = Join-Path $sample 'preserved-fixture-lock'
$working = Join-Path $repo 'file.txt'

function Read-BranchFrame {
    return ([RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable)
}

function Test-BranchFilterReady($Frame) {
    # The sidebar also has a filter. Require the whole active handler
    # inside this manager's field, allowing one DIP of rounding.
    $box = $Frame['hub-filter']
    $ready = $Frame['text-input-ready']
    return $box -and $ready -and $box.Count -eq 4 -and $ready.Count -eq 4 -and
        $ready[2] -gt 2 -and $ready[3] -gt 2 -and
        [Math]::Abs($ready[0]-$box[0])+2 -le $box[2]/2 -and
        [Math]::Abs($ready[1]-$box[1])+2 -le $box[3]/2 -and
        2*[Math]::Abs($ready[0]-$box[0])+$ready[2] -le $box[2]+2 -and
        2*[Math]::Abs($ready[1]-$box[1])+$ready[3] -le $box[3]+2
}

function Move-BranchRailToEnd {
    $rail = Get-CheckoutRegion 'delete-branches-rail'
    if (!$rail) {throw 'Expected the branch review rail.'}
    $probe.Click($rail[0],[int]($rail[1]+$rail[3]*0.47),$false)
    $report.Clicks.Add('delete-branches-rail bottom')
}

function Wait-BranchPreview([int] $Expected) {
    Wait-CheckoutCondition "fresh preview for $Expected branches" {
        $frame = Read-BranchFrame
        $frame.Contains('plan-confirm') -and $frame.Contains('delete-branches-rail') -and
            !$frame.Contains('delete-results-reselect') -and !$frame.Contains('plan-retry')
    }
    # Only six target rows fit in the preview. Inspect the final page before
    # allowing a confirmation, including after a fresh preview of the same set.
    if ($Expected -gt 6) { Move-BranchRailToEnd }
    $first = [Math]::Max(0,$Expected-6)
    $wanted = @($first..($Expected-1) | ForEach-Object { "delete-target-$_" })
    Wait-CheckoutCondition "preview ends at exactly $Expected targets" {
        $frame = Read-BranchFrame
        $shown = @($frame.Keys -cmatch '^delete-target-[0-9]+$')
        $frame.Contains('plan-confirm') -and !$frame.Contains('delete-results-reselect') -and
            $shown.Count -eq $wanted.Count -and !($wanted | Where-Object { !$frame.Contains($_) })
    }
}

function Show-DeleteResultEnd {
    Move-BranchRailToEnd
    Wait-CheckoutCondition 'last approved item visible after scrolling' {
        $frame = Read-BranchFrame
        $frame.Contains('delete-unchanged-9') -and !$frame.Contains('delete-unchanged-0') -and
            !$frame.Contains('delete-unchanged-10')
    }
}

function Get-BranchControls {
    param([int]$Rows,[int]$Eligible=-1,[int]$Picked=0,[int]$Hidden=0,[int]$Bytes=0,[switch]$Focused)
    # The first nine visible rows and the preview position can be identical
    # before and after a filter. Even a prefix can match all ten targets.
    $marker = if ($Eligible -lt 0) { "branches-free-rows-$Rows" }
        else { "branches-free-batch-$Bytes-$Rows-$Eligible-$Picked-$Hidden" }
    $show = @($marker,'hub-filter','hub-free','close-hub','hub-row-0','hub-selected-0')
    $hide = @('plan-cancel','plan-confirm','plan-preview','plan-retry','delete-results-reselect')
    if ($Rows -gt 1) { $show+='hub-row-1' } else { $hide+='hub-row-1' }
    if ($Eligible -lt 0) {
        $show+='branches-batch'
        $hide+='branches-all','branches-finish'
    } else {
        $show+='branches-all','branches-finish'
        $hide+='branches-batch'
    }
    if ($Picked -gt 0) { $show+='branches-preview' } else { $hide+='branches-preview' }
    if ($Focused) { $show+='text-input-ready' } else { $hide+='text-input-ready' }
    $stable = @{ Last=''; Boxes=$null }
    Wait-CheckoutCondition "painted $marker focus=$($Focused.IsPresent) at click $($report.Clicks.Count)" {
        $last = $stable.Last
        $stable.Last = ''
        $frame = Read-BranchFrame
        foreach ($key in $hide) { if ($frame.Contains($key)) { return $false } }
        if ($Focused -and !(Test-BranchFilterReady $frame)) { return $false }
        $boxes = [ordered]@{}
        foreach ($key in $show) {
            $box = $frame[$key]
            if (!$box -or $box.Count -ne 4 -or $box[2] -lt 4 -or $box[3] -lt 4) {return $false}
            $boxes[$key] = $box
        }
        $stable.Last = $boxes | ConvertTo-Json -Compress
        if ($last -cne $stable.Last) { return $false }
        $stable.Boxes = $boxes
        return $true
    }
    return $stable.Boxes
}

function Invoke-BranchControl([Collections.IDictionary]$Controls,[string]$Name) {
    $box = $Controls[$Name]
    if (!$box) {throw "Missing $Name in the checked frame."}
    $probe.Click($box[0],$box[1],$false)
    $report.Clicks.Add($Name)
}

function Open-BranchSelection {
    param([string]$Filter,[int]$FreeRows,[int]$Rows,[int]$Eligible,[switch]$SelectBeforeFilter)
    Invoke-CheckoutClick 'hub-free'
    Invoke-BranchControl (Get-BranchControls $FreeRows) 'branches-batch'
    # Exactly one free local branch is in the protected recovery namespace.
    $all = $FreeRows-1
    $batch = Get-BranchControls $FreeRows $all
    $selected = 0
    if ($SelectBeforeFilter) {
        Invoke-BranchControl $batch 'branches-all'
        $selected = $all
        $batch = Get-BranchControls $FreeRows $all -Picked $selected
    }
    Invoke-BranchControl $batch 'hub-filter'
    $null = Get-BranchControls $FreeRows $all -Picked $selected -Focused
    $probe.Text($Filter)
    $bytes = [Text.Encoding]::UTF8.GetByteCount($Filter)
    if ($SelectBeforeFilter) {
        return Get-BranchControls $Rows $Eligible -Picked $Eligible -Hidden ($selected-$Eligible) -Bytes $bytes -Focused
    }
    $filtered = Get-BranchControls $Rows $Eligible -Bytes $bytes -Focused
    Invoke-BranchControl $filtered 'branches-all'
    return Get-BranchControls $Rows $Eligible -Picked $Eligible -Bytes $bytes
}

function Invoke-BranchPreview([Collections.IDictionary]$Controls) {
    $offset = [RevGroveProbe]::ReadRecords($events).Count
    Invoke-BranchControl $Controls 'branches-preview'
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
}

try {
    $null = Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Batch Results')
    $null = Invoke-CheckoutGit @('config','--local','user.email','branches@example.invalid')
    $null = Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    [IO.File]::WriteAllText($working,'base')
    $null = Invoke-CheckoutGit @('add','--','file.txt')
    $null = Invoke-CheckoutGit @('commit','-q','-m','base')
    $base = Invoke-CheckoutGit @('rev-parse','HEAD')
    $branches = @(0..9 | ForEach-Object { 'cleanup/{0:D2}' -f $_ })
    foreach ($name in $branches + @('other','retry/reviewed','revgrove/recovery/preserved')) {
        $null = Invoke-CheckoutGit @('branch',$name)
    }
    $null = Invoke-CheckoutGit @('tag','cleanup/00')
    $null = Invoke-CheckoutGit @('config','--local','branch.cleanup/03.description','PRIVATE_DESCRIPTION')
    [IO.File]::WriteAllText($working,'tip')
    $null = Invoke-CheckoutGit @('add','--','file.txt')
    $null = Invoke-CheckoutGit @('commit','-q','-m','tip')
    $tip = Invoke-CheckoutGit @('rev-parse','HEAD')
    [IO.File]::WriteAllText($working,'dirty')
    $indexHash = (Get-FileHash -LiteralPath (Join-Path $repo '.git\index')).Hash

    Start-CheckoutWindow
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    $selection = Open-BranchSelection 'cleanup/' -FreeRows ($branches.Count+3) -Rows $branches.Count -Eligible $branches.Count -SelectBeforeFilter
    Invoke-BranchPreview $selection
    Wait-BranchPreview $branches.Count
    # The reference is free and merged but another local Git operation owns
    # this lock. Production code must never delete it or force a branch move.
    [IO.File]::WriteAllText($lock,'external test lock')
    Confirm-Checkout 'write-error'
    Test-CheckoutValue (Get-CheckoutCount 'delete-results-ready') '1' 'actual Git failure recorded once'
    Test-CheckoutValue ([IO.File]::ReadAllText($lock)) 'external test lock' 'external ref lock preserved'
    Wait-CheckoutCondition 'unchanged rows require another explicit preview' {
        $frame = Read-BranchFrame
        $frame.Contains('delete-unchanged-0') -and $frame.Contains('delete-unchanged-1') -and
            $frame.Contains('plan-retry') -and $frame.Contains('delete-results-reselect') -and !$frame.Contains('plan-confirm')
    }
    foreach ($name in $branches) {
        Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',"refs/heads/$name")) $base "locked transaction preserved $name"
    }
    Show-DeleteResultEnd

    # Only the script's own freshly created marker is moved aside. Nothing
    # outside the current fixture can be chosen as either operand.
    if (![IO.Path]::GetFullPath($lock).StartsWith("$sample\") -or ![IO.Path]::GetFullPath($savedLock).StartsWith("$sample\")) { throw 'Unsafe lock fixture.' }
    [IO.File]::Move($lock,$savedLock,$false)
    Invoke-CheckoutStep 'plan-retry' 'plan-ready'
    Wait-BranchPreview $branches.Count
    # Reproduce multiple observable outcomes before the new approval. These
    # are external fixture mutations and cannot be attributed to the app.
    $null = Invoke-CheckoutGit @('update-ref','-d','refs/heads/cleanup/00',$base)
    $null = Invoke-CheckoutGit @('update-ref','refs/heads/cleanup/01',$tip,$base)
    $null = Invoke-CheckoutGit @('update-ref','-d','refs/heads/cleanup/03',$base)
    $null = Invoke-CheckoutGit @('branch','cleanup/00/other',$tip)
    Confirm-Checkout 'write-error'
    Test-CheckoutValue (Get-CheckoutCount 'delete-results-ready') '2' 'stale preview also re-read exact selected refs'
    Wait-CheckoutCondition 'mixed outcomes require a fresh selection' {
        $frame = Read-BranchFrame
        $frame.Contains('delete-missing-0') -and $frame.Contains('delete-moved-1') -and
            $frame.Contains('delete-unchanged-2') -and $frame.Contains('delete-settings-3') -and
            $frame.Contains('delete-results-reselect') -and !$frame.Contains('plan-retry') -and !$frame.Contains('plan-confirm')
    }
    Show-DeleteResultEnd
    Test-CheckoutValue (Invoke-CheckoutGit @('config','--local','branch.cleanup/03.description')) 'PRIVATE_DESCRIPTION' 'residual configuration preserved'
    foreach ($path in $events,$layout) {
        Test-CheckoutValue ([RevGroveProbe]::ReadShared($path).Contains('PRIVATE_DESCRIPTION')) 'False' 'no configuration value in diagnostics'
    }
    Invoke-CheckoutStep 'delete-results-reselect' 'refs-ready'
    Wait-CheckoutCondition 'manager has no implicit batch after reselect' {
        $frame = Read-BranchFrame
        $frame.Contains('branches-batch') -and !$frame.Contains('branches-preview')
    }
    # Two names were deleted and a new nested name was added.
    $remaining = $branches.Count+3-2+1
    $null = Open-BranchSelection 'revgrove/recovery/' -FreeRows $remaining -Rows 1 -Eligible 0
    Wait-CheckoutCondition 'recovery namespace cannot be batch selected' {
        $frame = Read-BranchFrame
        $frame.Contains('branches-all') -and !$frame.Contains('branches-preview') -and
            $frame.Contains('hub-row-0') -and !$frame.Contains('hub-row-1')
    }
    Invoke-CheckoutClick 'close-hub'
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    $selection = Open-BranchSelection 'retry/' -FreeRows $remaining -Rows 1 -Eligible 1
    Invoke-BranchPreview $selection
    Wait-BranchPreview 1
    Confirm-Checkout
    Test-CheckoutValue (Invoke-CheckoutGit @('for-each-ref','--format=%(refname)','refs/heads/retry/')) '' 'only the new selection deleted'
    foreach ($name in 'cleanup/02','cleanup/04','cleanup/09','other','revgrove/recovery/preserved') {
        Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',"refs/heads/$name")) $base "untouched branch $name"
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/heads/cleanup/01')) $tip 'externally moved branch retained'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/heads/cleanup/00/other')) $tip 'prefix lookalike retained'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','refs/tags/cleanup/00')) $base 'same-named tag retained'
    Test-CheckoutValue ([IO.File]::ReadAllText($savedLock)) 'external test lock' 'original marker retained'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $tip 'HEAD unchanged'
    Test-CheckoutValue ([IO.File]::ReadAllText($working)) 'dirty' 'local edit preserved'
    Test-CheckoutValue (Get-FileHash -LiteralPath (Join-Path $repo '.git\index')).Hash $indexHash 'index unchanged'
    Test-CheckoutValue (Get-CheckoutCount 'plan-confirmed') '3' 'only the three explicit confirmations ran'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '1' 'one successful confirmation only'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '2' 'locked and stale batches both rejected'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Batch branch window did not exit normally.'}
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) interactions for branch batch result review."
