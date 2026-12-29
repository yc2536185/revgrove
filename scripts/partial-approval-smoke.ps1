#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$CaptureImages,
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='PartialApproval'

function Save-PartialFrame([string]$Name) {
    if (!$CaptureImages){return}
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-CheckoutCondition "paint $Name" {!(Test-Path -LiteralPath $flag)}
    $frame=Get-Content "$run\frame.json" -Raw|ConvertFrom-Json -AsHashtable
    if ($frame.Contains('capture_error')){throw $frame.capture_error}
    Copy-Item -LiteralPath "$run\scene.png" -Destination "$run\$Name.png"
    Copy-Item -LiteralPath $layout -Destination "$run\$Name.layout.json"
}
function Test-PartialIndex([string]$Expected,[string]$Why) {
    $testPath=Join-Path $run 'expected.txt'
    [IO.File]::WriteAllText($testPath,$Expected)
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',':reader.txt')) (Invoke-CheckoutGit @('hash-object','--no-filters','--',$testPath)) $Why
}
function Test-NoPartial([string]$Why) {
    Wait-CheckoutCondition $Why {
        (Get-CheckoutRegion '暂存文件') -and !(Get-CheckoutRegion '暂存选区') -and !(Get-CheckoutRegion '暂存此块')
    }
}
function Wait-PartialDialog([string]$Why,[int[]]$Adds,[int[]]$Removes) {
    Wait-CheckoutCondition $Why {
        if (!(Get-CheckoutRegion 'run-action')) {return $false}
        $v=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        foreach ($i in $Adds){if (!$v.Contains("partial-add-$i")) {return $false}}
        foreach ($i in $Removes){if (!$v.Contains("partial-remove-$i")) {return $false}}
        @($v.Keys -match '^partial-(add|remove)-\d+$').Count -eq $Adds.Length+$Removes.Length
    }
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Partial fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','partial@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $path=Join-Path $repo 'reader.txt'
    $prefix=(@('one','two','three','') -join [char]10)
    $shared=(@(5..19|ForEach-Object {"context $_"}) -join [char]10)+[char]10
    $old="旧版$([char]10)"
    $first="新增一$([char]10)"
    $second="新增二$([char]10)"
    $before=$prefix+$old+$shared+'tail old'+[char]10
    $after=$prefix+$first+$second+$shared+'tail new'+[char]10
    [IO.File]::WriteAllText($path,$before)
    $null=Invoke-CheckoutGit @('add','reader.txt')
    $null=Invoke-CheckoutGit @('commit','-qm','initial','--no-gpg-sign')
    [IO.File]::WriteAllText($path,$after)
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    if ($CaptureImages){$start.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run}
    $probe.Start($start,$repo)
    Wait-CheckoutCondition 'fresh checkout ready' {(Get-CheckoutCount 'history-complete') -gt 0}
    Invoke-CheckoutStep 'local' 'local-open'
    Invoke-CheckoutClick 'diff-cell-17'
    Test-NoPartial 'pure context has no partial action'
    Invoke-CheckoutClick 'recovery'
    Wait-CheckoutCondition 'pure context has no partial discard' {
        (Get-CheckoutRegion 'discard-files') -and !(Get-CheckoutRegion 'discard-selection') -and !(Get-CheckoutRegion 'discard-hunk')
    }
    Invoke-CheckoutClick 'recovery-close'
    Invoke-CheckoutClick 'diff-settings'
    Invoke-CheckoutClick 'diff-metadata'
    Invoke-CheckoutClick 'diff-settings'
    Invoke-CheckoutClick 'diff-cell-0'
    Test-NoPartial 'file header cannot represent a hunk'
    Invoke-CheckoutClick 'diff-cell-12'
    Wait-CheckoutCondition 'hunk header only offers the whole hunk' {
        !(Get-CheckoutRegion '暂存选区') -and (Get-CheckoutRegion '暂存此块')
    }
    Invoke-CheckoutClick '暂存此块'
    Wait-PartialDialog 'review shows both additions and the actual deletion' @(9,10) @(8)
    Save-PartialFrame 'whole-hunk'
    Invoke-CheckoutClick 'cancel-action'
    Test-PartialIndex $before 'cancel did not write the index'
    Invoke-CheckoutClick 'diff-cell-26'
    Invoke-CheckoutClick '暂存选区'
    Wait-PartialDialog 'only the chosen right-side addition' @(9) @()
    Save-PartialFrame 'one-row'
    Invoke-CheckoutStep 'run-action' 'write-ok'
    Test-PartialIndex ($prefix+$old+$first+$shared+'tail old'+[char]10) 'index contains exactly one reviewed addition'
    Test-CheckoutValue ([IO.File]::ReadAllText($path)) $after 'staging preserved the worktree'
    Invoke-CheckoutClick '已暂存'
    Wait-CheckoutCondition 'staged projection loaded' {(Get-CheckoutRegion '取消暂存文件') -and (Get-CheckoutRegion 'diff-cell-26')}
    Invoke-CheckoutClick 'diff-cell-26'
    Invoke-CheckoutClick '取消暂存选区'
    Wait-PartialDialog 'unstaging reverses the displayed change' @() @(8)
    Save-PartialFrame 'reverse-row'
    Invoke-CheckoutStep 'run-action' 'write-ok'
    Test-PartialIndex $before 'removing only the approved addition restored the initial index'
    Invoke-CheckoutClick '未暂存'
    Invoke-CheckoutClick 'diff-cell-26'
    Invoke-CheckoutClick '暂存此块'
    Wait-PartialDialog 'second hunk review' @(9,10) @(8)
    [IO.File]::AppendAllText($path,"outside$([char]10)")
    Invoke-CheckoutClick 'run-action'
    Wait-CheckoutCondition 'stale approval cannot be reused' {
        (Get-CheckoutRegion 'cancel-action') -and !(Get-CheckoutRegion 'run-action')
    }
    Test-PartialIndex $before 'late edit invalidated the approved hunk'
    Test-CheckoutValue ([IO.File]::ReadAllText($path)) ($after+'outside'+[char]10) 'late edit left intact'
    Invoke-CheckoutClick 'cancel-action'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed){throw 'Partial approval window did not close cleanly'}
Write-Host "PASS PartialApproval $($report.Checks.Count) checks, $($report.Clicks.Count) measured controls."
