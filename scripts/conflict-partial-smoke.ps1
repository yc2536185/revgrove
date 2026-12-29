#Requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RustExe,
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='ConflictPartial'
$file=Join-Path $repo 'conflict.txt'
$lf=[char]10
$markers='(?ms)^<{9} [^\n]*\n(?<ours>.*?)^\|{9} [^\n]*\n.*?^={9}\r?\n(?<other>.*?)^>{9} [^\n]*\n'
function Test-PendingLocation([string]$Draft,[int]$Block,[int]$Ordinal,[int]$Occurrences=1) {
    $todo=[regex]::Matches($Draft,$markers)
    $at=$todo[$Ordinal].Index
    $line=1+[regex]::Matches($Draft.Substring(0,$at),'\n').Count
    $length=[Text.Encoding]::UTF8.GetByteCount($Draft)
    $event="conflict-draft block=$Block line=$line pending=$($todo.Count) bytes=$length"
    Wait-CheckoutCondition $event { (Get-CheckoutCount $event) -ge $Occurrences }
    Wait-CheckoutCondition "marker $Block visible and no writing actions" {
        (Get-CheckoutRegion "conflict-line-$($line*3)") -and (Get-CheckoutRegion 'draft-open') -and
            !(Get-CheckoutRegion 'block-ours') -and !(Get-CheckoutRegion 'block-edit') -and
            !(Get-CheckoutRegion 'block-review') -and !(Get-CheckoutRegion 'block-preview') -and
            !(Get-CheckoutRegion 'result-edit') -and !(Get-CheckoutRegion 'plan-confirm')
    }
}
function Test-ConflictUnchanged([string]$Expected,[string]$Label) {
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) $Expected "same worktree at $Label"
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','-u','-z')) $stages "same stages at $Label"
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head "same HEAD at $Label"
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Conflict fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','conflict@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    [IO.File]::WriteAllText((Join-Path $repo '.gitattributes'),"*.txt -text conflict-marker-size=9$lf")
    $gap=(1..45|ForEach-Object {"context $_$lf"}) -join ''
    foreach($name in 'base','incoming','local') {
        if($name -eq 'incoming') {$null=Invoke-CheckoutGit @('switch','-q','-c','incoming')}
        if($name -eq 'local') {$null=Invoke-CheckoutGit @('switch','-q','main')}
        $body='开头'+[Environment]::NewLine+"header$lf$name A$lf$name B$lf$gap$name 2$lf$gap$name 3$($lf)end$lf"
        [IO.File]::WriteAllText($file,$body)
        $null=Invoke-CheckoutGit @('add','--','.gitattributes','conflict.txt')
        $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m',$name)
    }
    $info=New-CheckoutProcess $git
    foreach ($arg in '-c','merge.conflictStyle=diff3','merge','--no-edit','incoming') { $info.ArgumentList.Add($arg) }
    $child=[Diagnostics.Process]::Start($info)
    try { $child.WaitForExit(); if($child.ExitCode -ne 1){throw 'Expected merge conflict.'} } finally { $child.Dispose() }
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    $stages=Invoke-CheckoutGit @('ls-files','-u','-z')
    $original=[IO.File]::ReadAllText($file)
    $blocks=[regex]::Matches($original,$markers)
    if($blocks.Count -ne 3 -or !$stages) {throw 'Expected three nine-character diff3 regions.'}
    $first=$blocks[0]
    $draft=$original.Remove($first.Index,$first.Length).Insert($first.Index,$first.Groups['ours'].Value)
    Start-CheckoutWindow
    Invoke-CheckoutStep 'sequence-banner' 'sequence-ready'
    Invoke-CheckoutStep 'conflict-inspect' 'conflict-ready'
    Invoke-CheckoutStep 'conflict-blocks' 'conflict-blocks-open'
    Invoke-CheckoutStep 'block-ours' 'conflict-block-chosen'
    Invoke-CheckoutClick 'block-draft'
    Test-PendingLocation $draft 2 0
    Invoke-CheckoutClick 'draft-next'
    Test-PendingLocation $draft 3 1
    $probe.Key(0x72)
    Test-PendingLocation $draft 2 0 2
    Invoke-CheckoutClick 'draft-prev'
    Test-PendingLocation $draft 3 1 2
    Invoke-CheckoutStep 'conflict-refresh' 'conflict-protect reload'
    Invoke-CheckoutStep 'conflict-keep' 'conflict-keep'
    Test-PendingLocation $draft 3 1 2
    Invoke-CheckoutStep 'draft-open' 'conflict-draft-open block=3'
    Invoke-CheckoutStep 'block-theirs' 'conflict-block-chosen'
    $last=[regex]::Matches($draft,$markers)[1]
    $remaining=$draft.Remove($last.Index,$last.Length).Insert($last.Index,$last.Groups['other'].Value)
    Invoke-CheckoutClick 'block-draft'
    Test-PendingLocation $remaining 2 0
    Test-ConflictUnchanged $original 'partial review'
    $probe.Key(0x0d)
    Wait-CheckoutCondition 'Enter opened second block' { (Get-CheckoutCount 'conflict-draft-open block=2') -gt 0 }
    Invoke-CheckoutStep 'block-ours' 'conflict-block-chosen'
    Wait-CheckoutCondition 'all blocks resolved, separate full preview required' {
        (Get-CheckoutRegion 'block-preview') -and !(Get-CheckoutRegion 'block-draft') -and !(Get-CheckoutRegion 'block-review')
    }
    Invoke-CheckoutStep 'block-preview' 'conflict-block-preview'
    Wait-CheckoutCondition 'only a full preview has a review step' { Get-CheckoutRegion 'block-review' }
    Test-ConflictUnchanged $original 'full preview'
    $external='独立编辑器已经修改'+$lf
    [IO.File]::WriteAllText($file,$external)
    Invoke-CheckoutStep 'block-review' 'plan-rejected'
    Wait-CheckoutCondition 'stale preview blocked' { (Get-CheckoutRegion 'plan-cancel') -and !(Get-CheckoutRegion 'plan-confirm') }
    Test-ConflictUnchanged $external 'external edit'
    Invoke-CheckoutClick 'plan-cancel'
    Invoke-CheckoutStep 'conflict-close' 'conflict-protect close'
    Invoke-CheckoutStep 'conflict-discard' 'conflict-accept close'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Partial conflict window did not close cleanly' }
Write-Host "PASS ConflictPartial $($report.Checks.Count) checks, $($report.Clicks.Count) controls."
