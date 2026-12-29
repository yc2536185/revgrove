#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$CaptureImages,
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)
# Shared private-window primitives. Only this run's fixture is read or changed.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='ConflictMarkers'
$file=Join-Path $repo 'merge.md'
$attributes=Join-Path $repo '.git\info\attributes'
$lf=[char]10
function Start-MarkerWindow([bool]$ReadOnly) {
    $info=New-CheckoutProcess $exe
    $info.Environment['REVGROVE_DATA_DIR']="$run\data"
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_TIMINGS']=$events
    if ($CaptureImages){$info.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run}
    $probe.Start($info,$repo,$ReadOnly)
    Wait-CheckoutCondition 'private fixture loaded' {(Get-CheckoutCount 'history-complete') -gt 0}
    Invoke-CheckoutStep 'sequence-banner' 'sequence-ready'
    Invoke-CheckoutStep 'conflict-inspect' 'conflict-ready'
}
function Save-MarkerFrame([string]$Name) {
    if (!$CaptureImages){return}
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-CheckoutCondition "paint $Name" {!(Test-Path -LiteralPath $flag)}
    $frame=Get-Content "$run\frame.json" -Raw|ConvertFrom-Json -AsHashtable
    if ($frame.Contains('capture_error')){throw $frame.capture_error}
    Copy-Item -LiteralPath "$run\scene.png" -Destination "$run\$Name.png"
    Copy-Item -LiteralPath $layout -Destination "$run\$Name.layout.json"
}
function Set-MarkerContent([int]$Width,[string]$Text) {
    [IO.File]::WriteAllText($attributes,"*.md -text conflict-marker-size=$Width$lf")
    [IO.File]::WriteAllText($file,$Text)
    Invoke-CheckoutStep 'conflict-refresh' 'conflict-ready'
}
function Test-MarkerBlocked([string]$Label) {
    $raw=(Get-FileHash -LiteralPath $file).Hash
    $old=Get-CheckoutCount 'plan-rejected'
    $seen=Get-CheckoutCount 'plan-ready'
    Invoke-CheckoutClick 'resolve-mark'
    Wait-CheckoutCondition "preview finished $Label" {
        (Get-CheckoutCount 'plan-rejected') -gt $old -or (Get-CheckoutCount 'plan-ready') -gt $seen
    }
    Wait-CheckoutCondition "preview rendered $Label" {(Get-CheckoutRegion 'plan-cancel')}
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','-u','-z')) $stages "$Label preserved all index stages"
    Test-CheckoutValue (Get-FileHash -LiteralPath $file).Hash $raw "$Label preserved the worktree"
    if ((Get-CheckoutCount 'plan-ready') -gt $seen -or (Get-CheckoutRegion 'plan-confirm')) {
        $report.UnsafeApproval=$Label
        $report.ConfirmVisible=[bool](Get-CheckoutRegion 'plan-confirm')
        throw "Unresolved markers offered for approval in $Label. No write was confirmed."
    }
    Wait-CheckoutCondition "cannot confirm $Label" { (Get-CheckoutRegion 'plan-preview') -and !(Get-CheckoutRegion 'plan-confirm') }
    if ($Label -eq 'configured-nine-actual-seven') {Save-MarkerFrame 'marker-rejected'}
    Invoke-CheckoutClick 'plan-cancel'
}
try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Isolated merge')
    $null=Invoke-CheckoutGit @('config','--local','user.email','conflict@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $null=[IO.Directory]::CreateDirectory((Split-Path $attributes))
    [IO.File]::WriteAllText($attributes,"*.md -text conflict-marker-size=9$lf")
    foreach ($name in 'base','incoming','local') {
        if ($name -eq 'incoming') {$null=Invoke-CheckoutGit @('switch','-q','-c','incoming')}
        if ($name -eq 'local') {$null=Invoke-CheckoutGit @('switch','-q','main')}
        [IO.File]::WriteAllText($file,"标题$lf$name$lf")
        $null=Invoke-CheckoutGit @('add','--','merge.md')
        $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m',$name)
    }
    $info=New-CheckoutProcess $git
    foreach($arg in '-c','merge.conflictStyle=diff3','merge','--no-edit','incoming') {$info.ArgumentList.Add($arg)}
    $child=[Diagnostics.Process]::Start($info)
    try {$child.WaitForExit();if($child.ExitCode -ne 1){throw 'Expected one merge conflict.'}} finally {$child.Dispose()}
    $stages=Invoke-CheckoutGit @('ls-files','-u','-z')
    if (!$stages -or ![IO.File]::ReadAllText($file).Contains('<<<<<<<<< HEAD')) {throw 'Bad initial fixture'}
    $original=Invoke-CheckoutGit @('rev-parse','HEAD')
    [IO.File]::WriteAllText($file, (@('<<<<<<< HEAD','本地','=======','对方','>>>>>>> incoming') -join [Environment]::NewLine))
    Start-MarkerWindow $false
    Invoke-CheckoutClick 'conflict-current'
    Wait-CheckoutCondition 'seven-character marker visible at width nine' {(Get-CheckoutRegion 'conflict-next')}
    Save-MarkerFrame 'marker-seven'
    Test-MarkerBlocked 'configured-nine-actual-seven'
    Set-MarkerContent 7 ((@('<<<<<<<<< HEAD','本地','||||||||| base','祖先','=========','对方','>>>>>>>>> incoming') -join $lf))
    Test-MarkerBlocked 'configured-seven-actual-nine'
    Set-MarkerContent 9 ([string][char]0xFEFF+'<<<<<<< HEAD')
    Test-MarkerBlocked 'BOM-prefixed-orphan'
    Set-MarkerContent 4 '<<<< HEAD'
    Wait-CheckoutCondition 'custom width four discovered' {(Get-CheckoutRegion 'conflict-next')}
    Invoke-CheckoutClick 'conflict-next'
    Save-MarkerFrame 'marker-four'
    Test-MarkerBlocked 'custom-four'
    Set-MarkerContent 7 '||||||||| ancestor'
    Test-MarkerBlocked 'diff3-ancestor-only'
    Set-MarkerContent 9 '>>>>>>> incoming'
    Test-MarkerBlocked 'closing-line-only'
    $safe=@('中文标题','================','', '正文 A << B','======== section ========','') -join $lf
    Set-MarkerContent 7 $safe
    Invoke-CheckoutStep 'resolve-mark' 'plan-ready'
    Wait-CheckoutCondition 'Markdown allows separate confirmation' {(Get-CheckoutRegion 'plan-confirm')}
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','-u','-z')) $stages 'preview leaves the conflict intact'
    Invoke-CheckoutStep 'plan-confirm' 'write-ok'
    $id=Invoke-CheckoutGit @('hash-object','--no-filters','--','merge.md')
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',':merge.md')) $id 'staged Markdown is byte-identical'
    Invoke-CheckoutStep 'undo-resolution-0' 'plan-ready'
    Invoke-CheckoutStep 'plan-confirm' 'write-ok'
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','-u','-z')) $stages 'undo restored all three stages'
    Test-CheckoutValue ([IO.File]::ReadAllText($file)) $safe 'undo retained the manual edit'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $original 'no HEAD change'
    if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode -ne 0) {throw 'Writable fixture window did not close'}
    $report.MainExitCode=$probe.Child.ExitCode
    $probe.Dispose()
    $probe=[RevGroveProbe]::new()
    $layout="$run\readonly-layout.json"
    $events="$run\readonly-events.tsv"
    [IO.File]::WriteAllText($attributes,"*.md -text conflict-marker-size=4$lf")
    [IO.File]::WriteAllText($file,"<<<< HEAD$lf")
    Start-MarkerWindow $true
    Wait-CheckoutCondition 'read-only has custom navigation and no resolution controls' {
        (Get-CheckoutRegion 'conflict-next') -and !(Get-CheckoutRegion 'resolve-mark') -and !(Get-CheckoutRegion 'conflict-blocks')
    }
    Invoke-CheckoutClick 'conflict-next'
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','-u','-z')) $stages 'read-only kept all stages'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Marker test window did not close normally.'}
Write-Host "PASS ConflictMarkers $($report.Checks.Count) checks, $($report.Clicks.Count) clicks."
