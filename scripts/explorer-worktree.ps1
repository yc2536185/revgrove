#Requires -Version 7.2
# Dot-source after checkout-probe.ps1. The caller owns the private desktop,
# both fixture tabs and the Explorer acceptance/denial checks.
function Invoke-ExplorerTreeChecks {
    $fixture = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($sample))
    $mainPath = [IO.Path]::GetFullPath($repo)
    $treePath = [IO.Path]::GetFullPath($linked)
    $pointer = Join-Path $treePath '.git'
    if ($fixture -eq [IO.Path]::GetPathRoot($fixture) -or $treePath -eq $mainPath -or
        [IO.Path]::GetDirectoryName($mainPath) -ne $fixture -or
        [IO.Path]::GetDirectoryName($treePath) -ne $fixture -or ![IO.File]::Exists($pointer)) {
        throw 'Expected two private sibling checkouts and a linked gitfile.'
    }
    foreach ($path in $fixture, $mainPath, $treePath, $pointer) {
        if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Unexpected reparse point in the worktree fixture.'
        }
    }
    $listArgs = @('worktree','list','--porcelain','-z')
    $registration = Invoke-CheckoutGit $listArgs
    $roots = @($registration -split [char]0 | Where-Object { $_.StartsWith('worktree ') } |
        ForEach-Object { [IO.Path]::GetFullPath($_.Substring(9)) })
    if ($roots.Count -ne 2 -or $roots[0] -ne $mainPath -or $roots[1] -ne $treePath) {
        throw 'The second worktree row must be the only linked checkout.'
    }
    $pointerHash = (Get-FileHash -LiteralPath $pointer).Hash
    $opens = Get-CheckoutCount 'worktree-open-verified'
    $held = Join-Path $fixture ('held-' + [guid]::NewGuid().ToString('N'))
    $heldPointer = Join-Path $held '.git'
    $replacement = Join-Path $fixture ('replacement-' + [guid]::NewGuid().ToString('N'))

    function Wait-ExplorerTreeCard([string] $Label, [switch] $Blocked) {
        Wait-CheckoutCondition $Label {
            $frame = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
            if (!$frame['hub-selected-1'] -or !$frame['hub-selected-source-1'] -or
                !($frame['tree-ready-1'] -or $frame['tree-upstream-1']) -or
                !$frame['tree-open'] -or !$frame['reload-hub'] -or !$frame['close-hub']) {
                return $false
            }
            return ([bool]$frame['tree-explorer'] -ne $Blocked.IsPresent -and
                [bool]$frame['tree-explorer-disabled'] -eq $Blocked.IsPresent)
        }
    }

    Invoke-CheckoutStep 'manage-trees' 'trees-ready'
    Invoke-CheckoutClick 'hub-row-1'
    Wait-ExplorerTreeCard 'linked checkout selected and ready for Explorer'
    Confirm-ExplorerTarget -Name 'tree-explorer' -Root $sample -Directory $linked -Action {
        Invoke-CheckoutClick 'tree-explorer'
    }
    Wait-ExplorerTreeCard 'Explorer left the linked detail selected'

    # Change only the root identity after the card is ready. Move the actual
    # gitfile so its bytes, file ID and the worktree registration all survive.
    [IO.Directory]::Move($treePath, $held)
    try {
        $null = [IO.Directory]::CreateDirectory($treePath)
        try {
            [IO.File]::Move($heldPointer, $pointer)
            try {
                Test-CheckoutValue (Invoke-CheckoutGit $listArgs) $registration 'replacement retained the Git registration'
                Confirm-ExplorerDenied -Name 'tree-replaced' -Root $sample -Signal 'tree-reveal-rejected' -Action {
                    Invoke-CheckoutClick 'tree-explorer'
                }
                Wait-ExplorerTreeCard 'same gitfile in a new root was rejected' -Blocked
            } finally { [IO.File]::Move($pointer, $heldPointer) }
        } finally { [IO.Directory]::Move($treePath, $replacement) }
    } finally { [IO.Directory]::Move($held, $treePath) }
    # Restore the checkout first. Never delete the checkout path or recursively
    # clean a replacement that unexpectedly acquired files during the check.
    [IO.Directory]::Delete($replacement, $false)

    Invoke-CheckoutStep 'reload-hub' 'tree-detail-ready'
    Wait-ExplorerTreeCard 'original checkout ready again before disconnect'
    [IO.Directory]::Move($treePath, $held)
    try {
        Confirm-ExplorerDenied -Name 'tree-missing' -Root $sample -Signal 'tree-reveal-rejected' -Action {
            Invoke-CheckoutClick 'tree-explorer'
        }
        Wait-ExplorerTreeCard 'missing linked checkout was rejected' -Blocked
    } finally { [IO.Directory]::Move($held, $treePath) }

    Test-CheckoutValue (Get-FileHash -LiteralPath $pointer).Hash $pointerHash 'original linked gitfile restored'
    Test-CheckoutValue (Invoke-CheckoutGit $listArgs) $registration 'original worktree registration restored'
    Test-CheckoutValue (Get-CheckoutCount 'worktree-open-verified') $opens 'Explorer did not activate the linked tab'
    Invoke-CheckoutClick 'close-hub'
    Wait-CheckoutCondition 'worktree manager closed after Explorer checks' {
        !(Get-CheckoutRegion 'close-hub') -and (Get-CheckoutRegion 'manage-trees')
    }
}
