#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

. "$PSScriptRoot\checkout-probe.ps1" -Suite related-scope -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds


$inner = Join-Path $repo 'inner'
$ordinary = Join-Path $repo 'ordinary'
$old = Join-Path $sample 'retained-original.git'
$replacement = Join-Path $sample 'retained-substitute.git'
$innerGit = Join-Path $inner '.git'
$outerTree = Join-Path $sample 'outer-sibling'
$innerTree = Join-Path $repo 'inner-sibling'
$otherTree = Join-Path $sample 'substitute-sibling'
$scanned = Join-Path $repo 'scanned'
$scanAdmin = Join-Path $scanned '.git'
$savedScan = Join-Path $sample 'scan-backup.git'
$linkedMarker = Join-Path $innerTree '.git'
$savedMarker = Join-Path $sample 'linked-marker'
$session = Join-Path $run 'data\session.json'

function Initialize-ScopeOwner([string] $Folder, [string] $Branch, [string] $Sibling) {
    $null = Invoke-CheckoutGit @('-C',$Folder,'init','--quiet','--template=','-b',$Branch,'.')
    Test-CheckoutValue ([IO.Path]::GetFullPath((Invoke-CheckoutGit @('-C',$Folder,'rev-parse','--show-toplevel')))) $Folder 'fixture owner is exact root'
    $null = Invoke-CheckoutGit @('-C',$Folder,'config','--local','user.name','Scope Fixture')
    $null = Invoke-CheckoutGit @('-C',$Folder,'config','--local','user.email','scope@example.invalid')
    $null = Invoke-CheckoutGit @('-C',$Folder,'config','--local','core.autocrlf','false')
    $file = Join-Path $Folder 'tracked.txt'
    if (![IO.File]::Exists($file)) { [IO.File]::WriteAllText($file,'fixture') }
    $null = Invoke-CheckoutGit @('-C',$Folder,'add','--','tracked.txt')
    $null = Invoke-CheckoutGit @('-C',$Folder,'commit','--quiet','-m',"seed $Branch")
    $null = Invoke-CheckoutGit @('-C',$Folder,'worktree','add','--quiet','-b',"$Branch-sibling",'--',$Sibling,'HEAD')
}

function Move-ScopeAdmin([string] $From,[string] $To) {
    $allowed = @($innerGit,$old,$replacement,$scanAdmin,$savedScan)
    foreach ($path in $From,$To) {
        $full = [IO.Path]::GetFullPath($path)
        if ($full -cnotin $allowed -or !$full.StartsWith("$sample\")) { throw 'Invalid fixture metadata location.' }
    }
    [IO.Directory]::Move($From,$To)
}

function Get-ScopeSpace {
    ([RevGroveProbe]::ReadShared($session) | ConvertFrom-Json -AsHashtable).library.spaces[0]
}

function Wait-ScopeReport([bool] $Invalid,[string] $Label) {
    Wait-CheckoutCondition $Label {
        (Get-CheckoutRegion 'summary-complete') -and [bool](Get-CheckoutRegion 'retry-checks') -eq $Invalid
    }
}

function Test-ScopeChoices([bool] $One,[string] $Label) {
    Wait-CheckoutCondition $Label {
        (Get-CheckoutRegion 'scan-all') -and !(Get-CheckoutRegion 'check-path-1') -and
            [bool](Get-CheckoutRegion 'check-path-0') -eq $One -and
            [bool](Get-CheckoutRegion 'library-save') -eq $One
    }
}

function Open-ScopeBatch {
    Invoke-CheckoutClick 'catalog-select'
    Invoke-CheckoutClick 'bulk-all'
    Invoke-CheckoutClick 'bulk-linked'
}

function Test-CollectedRoot([int] $Row,[string] $Path,[switch] $Linked) {
    $space = Get-ScopeSpace
    Test-CheckoutValue ([IO.Path]::GetFullPath($space.repos[$Row].path)) $Path 'collected row path'
    Test-CheckoutValue $space.repos[$Row].verified_root 'True' 'exact-root requirement persisted before first use'
    if ($Linked) {
        if (![IO.Path]::GetFullPath($linkedMarker).StartsWith("$sample\") -or
            ![IO.Path]::GetFullPath($savedMarker).StartsWith("$sample\")) { throw 'Unsafe linked fixture.' }
        [IO.File]::Move($linkedMarker,$savedMarker,$false)
    } else {
        Move-ScopeAdmin $scanAdmin $savedScan
    }
    Test-CheckoutValue ([IO.Path]::GetFullPath((Invoke-CheckoutGit @('-C',$Path,'rev-parse','--show-toplevel')))) $repo 'ordinary discovery would select the outer repository'
    Invoke-CheckoutStep "library-$Row" 'checkout-unavailable'
    Wait-CheckoutCondition 'collected root cannot redirect to the parent' {
        !(Get-CheckoutRegion 'action-menu') -and !(Get-CheckoutRegion 'commit-0')
    }
    if ($Linked) {
        [IO.File]::Move($savedMarker,$linkedMarker,$false)
    } else {
        Move-ScopeAdmin $savedScan $scanAdmin
    }
    $count = Get-CheckoutCount 'history-complete'
    $probe.Key(116)
    Wait-CheckoutCondition 'the exact collected checkout opens after restoration' {
        (Get-CheckoutCount 'history-complete') -gt $count -and (Get-CheckoutRegion 'action-menu')
    }
    $space = Get-ScopeSpace
    Test-CheckoutValue ([IO.Path]::GetFullPath($space.tabs[$space.selected])) $Path 'restoration retained the selected root'
}

function Test-InvalidRoot([string] $Label) {
    Invoke-CheckoutStep 'reload-catalog' 'summary-refresh'
    Wait-ScopeReport $true "$Label is unavailable in the summary"
    Invoke-CheckoutClick 'view-6'
    Wait-CheckoutCondition "$Label is the only unavailable seed" {
        (Get-CheckoutRegion 'library-0') -and !(Get-CheckoutRegion 'library-1')
    }
    Invoke-CheckoutClick 'library-0' -Secondary
    Test-ScopeChoices $false "$Label cannot discover another owner's sibling"
    Invoke-CheckoutClick 'library-cancel'
    Open-ScopeBatch
    Test-ScopeChoices $false "$Label is rejected by bulk collection"
    Invoke-CheckoutClick 'library-cancel'
    Invoke-CheckoutClick 'bulk-cancel'
    Invoke-CheckoutClick 'view-0'
    Test-CheckoutValue (Get-ScopeSpace).repos.Count '2' "$Label did not change catalog membership"
}

try {
    Initialize-ScopeOwner $repo 'outer' $outerTree
    $null = New-Item -ItemType Directory -Path $inner,$ordinary
    Initialize-ScopeOwner $inner 'nested' $innerTree
    $ownerHead = Invoke-CheckoutGit @('-C',$inner,'rev-parse','HEAD')
    $outerHead = Invoke-CheckoutGit @('rev-parse','HEAD')
    $originalIndex = (Get-FileHash -LiteralPath "$innerGit\index").Hash
    $outerIndex = (Get-FileHash -LiteralPath "$repo\.git\index").Hash
    $space = @{
        name='Owner scope'
        repos=@(
            @{path=$inner;alias='Existing nested';verified_root=$true},
            @{path=$ordinary;alias='First discovery';verified_root=$false}
        )
        tabs=@($inner)
        selected=0
    }
    @{schema=2;library=@{current=0;spaces=@($space)}} | ConvertTo-Json -Depth 8 |
        Set-Content -LiteralPath $session -Encoding utf8NoBOM
    Start-CheckoutWindow $inner
    Invoke-CheckoutClick 'overview'
    Wait-ScopeReport $false 'available root and ordinary first discovery'
    Invoke-CheckoutClick 'library-0' -Secondary
    Test-ScopeChoices $true 'valid nested seed offers one related checkout'
    Invoke-CheckoutClick 'library-cancel'
    Invoke-CheckoutClick 'library-1' -Secondary
    Test-ScopeChoices $false 'an ordinary directory does not authorize collecting the outer repository'
    Invoke-CheckoutClick 'library-cancel'
    Open-ScopeBatch
    Test-ScopeChoices $true 'mixed selection contains only one authorized sibling'
    Invoke-CheckoutClick 'library-cancel'
    Invoke-CheckoutClick 'bulk-cancel'

    Move-ScopeAdmin $innerGit $old
    Test-CheckoutValue ([IO.Path]::GetFullPath((Invoke-CheckoutGit @('-C',$inner,'rev-parse','--show-toplevel')))) $repo 'plain Git would discover the parent repository'
    Test-InvalidRoot 'detached metadata'
    Initialize-ScopeOwner $inner 'substitute' $otherTree
    Test-InvalidRoot 'same path with a different repository'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$inner,'branch','--show-current')) 'substitute' 'substitute branch did not change'
    Move-ScopeAdmin $innerGit $replacement
    Move-ScopeAdmin $old $innerGit

    Invoke-CheckoutStep 'reload-catalog' 'summary-refresh'
    Wait-ScopeReport $false 'the original physical owner is available again'
    Open-ScopeBatch
    Test-ScopeChoices $true 'bulk retry offers only the restored checkout sibling'
    Invoke-CheckoutClick 'library-save'
    Wait-CheckoutCondition 'saved only the restored inner sibling' {
        $items = @((Get-ScopeSpace).repos | ForEach-Object { [IO.Path]::GetFullPath($_.path) })
        $items.Count -eq 3 -and $items -contains $innerTree -and $items -notcontains $outerTree -and $items -notcontains $otherTree
    }
    Test-CheckoutValue (Get-ScopeSpace).tabs.Count '1' 'collecting a worktree did not open it'

    # Opening an explicitly new ordinary path is still allowed to discover
    # its enclosing repository. The catalog retains only its exact root.
    Invoke-CheckoutStep 'library-1' 'history-complete'
    Wait-CheckoutCondition 'ordinary first open still resolves to the enclosing repository' {
        $s = Get-ScopeSpace
        $tabs = @($s.tabs | ForEach-Object {[IO.Path]::GetFullPath($_)})
        $tabs.Count -eq 2 -and $tabs -contains $repo -and $tabs -contains $inner -and
            @($s.repos | Where-Object { [IO.Path]::GetFullPath($_.path) -eq $repo -and $_.verified_root }).Count -eq 1
    }
    Invoke-CheckoutClick 'overview'
    Test-CollectedRoot 2 $innerTree -Linked
    $null = New-Item -ItemType Directory -Path $scanned
    Initialize-ScopeOwner $scanned 'scan-root' (Join-Path $sample 'scan-sibling')
    Invoke-CheckoutClick 'overview'
    Invoke-CheckoutClick 'scan'
    $probe.Text($scanned)
    Invoke-CheckoutClick 'library-save'
    Test-ScopeChoices $true 'the nested scan offered only the selected repository'
    Invoke-CheckoutClick 'library-save'
    Wait-CheckoutCondition 'one scan result collected' { (Get-ScopeSpace).repos.Count -eq 4 }
    Test-CollectedRoot 3 $scanned
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$inner,'rev-parse','HEAD')) $ownerHead 'inner HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $outerHead 'outer HEAD unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$innerGit\index").Hash $originalIndex 'inner index unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath "$repo\.git\index").Hash $outerIndex 'outer index unchanged'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') '0' 'no Git writes requested'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') '0' 'no failed Git writes'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Related checkout scope window did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks for nested, replaced and recovered dashboard roots."
