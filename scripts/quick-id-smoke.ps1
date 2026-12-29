#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int] $TimeoutSeconds=40
)
. "$PSScriptRoot\checkout-probe.ps1" -Suite quick-id -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$history=Join-Path $run 'history.ndjson'
function Read-QuickHistory {
    if (![IO.File]::Exists($history)) {return $null}
    $last=[RevGroveProbe]::ReadRecords($history)|Select-Object -Last 1
    if ($last) {return ConvertFrom-Json -InputObject $last -AsHashtable}
}
function Open-QuickId([string]$Text) {
    Invoke-CheckoutClick 'palette'
    Wait-CheckoutCondition 'command palette ready' {Get-CheckoutRegion 'dismiss-palette'}
    $probe.Text("#$Text")
}
function Find-QuickId([string]$Text, [switch]$Rejected, [switch]$Click) {
    $eventName=if($Rejected){'local-commit-refused'}else{'local-commit-located'}
    $before=Get-CheckoutCount $eventName
    Open-QuickId $Text
    Wait-CheckoutCondition 'repository ID action visible' {Get-CheckoutRegion 'palette-resolve-id'}
    Test-CheckoutValue (Get-CheckoutCount $eventName) $before 'typing a prefix did not navigate'
    if($Click) {Invoke-CheckoutClick 'palette-resolve-id'}else{$probe.Key(13)}
    Wait-CheckoutCondition "explicit action $eventName" {
        !(Get-CheckoutRegion 'dismiss-palette') -and (Get-CheckoutCount $eventName) -gt $before
    }
}
try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Quick ID')
    $null=Invoke-CheckoutGit @('config','--local','user.email','id@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','commit.gpgSign','false')
    [IO.File]::WriteAllText((Join-Path $repo 'file.txt'),'1234')
    $null=Invoke-CheckoutGit @('add','--','file.txt')
    $null=Invoke-CheckoutGit @('commit','--no-gpg-sign','-qm','Visible parent')
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    $tree=Invoke-CheckoutGit @('rev-parse','HEAD^{tree}')
    # The detached commit is genuinely absent from the branch/tag walk.
    $other=Invoke-CheckoutGit @('commit-tree',$tree,'-p',$head,'-m','Detached local change')
    if($other -notmatch '^[0-9a-f]{40}$'){throw 'Invalid fixture commit'}
    $null=Invoke-CheckoutGit @('tag','--no-sign','-a','preview','-m','tag object',$head)
    $tag=Invoke-CheckoutGit @('rev-parse','refs/tags/preview')
    $refs=Invoke-CheckoutGit @('show-ref')
    $index=Invoke-CheckoutGit @('rev-parse','--path-format=absolute','--git-path','index')
    $beforeIndex=(Get-FileHash -LiteralPath $index).Hash
    $app=New-CheckoutProcess $exe
    $app.Environment['REVGROVE_DATA_DIR']="$run\data"
    $app.Environment['REVGROVE_TIMINGS']=$events
    $app.Environment['REVGROVE_UI_LAYOUT']=$layout
    $app.Environment['REVGROVE_HISTORY_TRACE']=$history
    $probe.Start($app,$repo,$true)
    Wait-CheckoutCondition 'only the named branch was loaded' {
        $r=Read-QuickHistory
        $r -and $r.rows -eq 1 -and $r.selected -ceq $head -and (Get-CheckoutRegion 'commit-0')
    }
    Find-QuickId ($other.Substring(0,12).ToUpperInvariant())
    Wait-CheckoutCondition 'detached revision is the selected history anchor' {
        $r=Read-QuickHistory
        $r.selected -ceq $other -and $r.tip -ceq $other -and
            (Get-CheckoutRegion 'diff-empty-commit') -and (Get-CheckoutRegion 'history-back')
    }
    Invoke-CheckoutClick 'history-back'
    Wait-CheckoutCondition 'one step restores previous scope and selection' {
        $r=Read-QuickHistory
        !$r.tip -and $r.selected -ceq $head -and $r.rows -eq 1 -and (Get-CheckoutRegion 'encoding')
    }
    Find-QuickId $tag -Rejected
    Find-QuickId ('f'*40) -Rejected -Click
    Test-CheckoutValue (Read-QuickHistory).selected $head 'failed lookup did not change the selected commit'
    Open-QuickId ($head.Substring(0,8)+'^2')
    Wait-CheckoutCondition 'no revision expressions in the local resolver' { !(Get-CheckoutRegion 'palette-resolve-id') }
    $probe.Key(27)
    Wait-CheckoutCondition 'dismissed rejected expression' {!(Get-CheckoutRegion 'dismiss-palette')}
    Invoke-CheckoutClick 'local'
    Wait-CheckoutCondition 'local status shown' {Get-CheckoutRegion 'diff-clean'}
    Find-QuickId $other -Click
    Wait-CheckoutCondition 'full ID also works from the local status' {
        (Read-QuickHistory).selected -ceq $other -and (Get-CheckoutRegion 'diff-empty-commit')
    }
    Test-CheckoutValue (Get-CheckoutCount 'local-commit-located') 2 'two successful lookups'
    Test-CheckoutValue (Get-CheckoutCount 'local-commit-refused') 2 'two invalid objects refused'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no writes from navigation'
    Test-CheckoutValue (Invoke-CheckoutGit @('show-ref')) $refs 'all references preserved'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $beforeIndex 'index unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain')) '' 'worktree clean'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally { Stop-CheckoutWindow }
if (!$report.Passed){throw 'Unexpected quick-ID window exit'}
Write-Host "PASS $($report.Checks.Count) checks for explicit global ID lookup and history restoration"
