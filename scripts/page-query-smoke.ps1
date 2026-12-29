#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='PageQuery'
function Read-PageFrame {
    return ([RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable)
}
function Test-PageInputReady($Frame) {
    # Both probes use center x/y and width/height in DIP. Ignore focus on
    # any other editor, including the history and sidebar search boxes.
    $box=$Frame['byte-field']
    $ready=$Frame['text-input-ready']
    return $box -and $ready -and $box.Count -eq 4 -and $ready.Count -eq 4 -and
        $ready[2] -gt 2 -and $ready[3] -gt 2 -and
        [Math]::Abs($ready[0]-$box[0])+2 -le $box[2]/2 -and
        [Math]::Abs($ready[1]-$box[1])+2 -le $box[3]/2
}
function Wait-PageStatus([string]$Label,[string]$Id,[switch]$Focused) {
    Wait-CheckoutCondition $Label {
        $frame=Read-PageFrame
        $frame.Contains($Id) -and $frame.Contains('byte-field') -and $frame.Contains('byte-submit') -and
            !$frame.Contains('byte-cancel') -and (!$Focused -or (Test-PageInputReady $frame))
    }
}
function Wait-PageError([string]$Label,[switch]$Focused) {
    # byte-page-error is traced before repaint. The error footer itself is
    # plain text, so distinguish it from every other footer on the same frame.
    Wait-CheckoutCondition $Label {
        $frame=Read-PageFrame
        $frame.Contains('byte-field') -and $frame.Contains('byte-submit') -and $frame.Contains('rail-bytes') -and
            !$frame.Contains('byte-cancel') -and !$frame.Contains('byte-hit') -and !$frame.Contains('byte-selection') -and
            !$frame.Contains('byte-summary') -and (!$Focused -or (Test-PageInputReady $frame))
    }
}
function Get-PageOffsets {
    @([RevGroveProbe]::ReadRecords($events) | Where-Object {$_ -match 'byte-page page='})
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Page fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','page@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $file=Join-Path $repo 'samples.bin'
    foreach($offset in 10,20) {
        $writer=[IO.File]::Open($file,[IO.FileMode]::Create)
        try {
            $writer.SetLength(65*1024*1024)
            $writer.Position=$offset
            $writer.Write([byte[]]@(0xaa,0xbb,0xcc))
            $writer.Position=$writer.Length-5
            $writer.Write([byte[]]@(0xde,0xad,0xbe,0xef,0x01))
        } finally { $writer.Dispose() }
        $null=Invoke-CheckoutGit @('add','--','samples.bin')
        $null=Invoke-CheckoutGit @('commit','--quiet','--no-gpg-sign','-m',"offset $offset")
    }
    $original=Invoke-CheckoutGit @('rev-parse','HEAD')
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $probe.Start($start,$repo,$true)
    Wait-CheckoutCondition 'binary fixture open' {
        $frame=Read-PageFrame
        $frame.Contains('byte-search') -and $frame.Contains('byte-summary')
    }
    Invoke-CheckoutClick 'byte-search'
    Wait-PageStatus 'first search field painted and focused' 'byte-summary' -Focused
    $probe.Text('AA')
    Invoke-CheckoutClick 'byte-submit'
    Wait-PageStatus 'initial hit' 'byte-hit'
    if (@(Get-PageOffsets)[-1] -notmatch 'format=Hex offset=20 ') {throw 'Wrong right-side position'}
    Invoke-CheckoutClick 'byte-side'
    Wait-PageStatus 'target change cleared prior hit' 'byte-summary'
    Invoke-CheckoutClick 'byte-submit'
    Wait-PageStatus 'left-side hit' 'byte-hit'
    if (@(Get-PageOffsets)[-1] -notmatch 'format=Hex offset=10 ') {throw 'Wrong left-side position'}
    Invoke-CheckoutClick 'byte-scope'
    Wait-PageStatus 'scope change cleared prior hit' 'byte-summary'
    Invoke-CheckoutClick 'byte-submit'
    Wait-PageStatus 'page-only hit' 'byte-hit'
    Invoke-CheckoutClick 'byte-field'
    Wait-PageStatus 'page-only hit still visible with query focused' 'byte-hit' -Focused
    $probe.Text(' BB')
    Wait-PageStatus 'text edit cleared prior hit' 'byte-summary'
    Invoke-CheckoutClick 'byte-submit'
    Wait-PageStatus 'edited query hit' 'byte-hit'
    Invoke-CheckoutClick 'byte-scope'
    Invoke-CheckoutClick 'byte-close'
    Invoke-CheckoutClick 'byte-search'
    Wait-PageStatus 'whole-file search field reopened and focused' 'byte-summary' -Focused
    $probe.Text('DE AD BE EF')
    $before=@(Get-PageOffsets).Count
    $frame=Read-PageFrame
    $point=$frame['byte-submit']
    $field=$frame['byte-field']
    # No test-driver pause between launch and the next input event.
    $probe.Click($point[0],$point[1],$false)
    $probe.Click($field[0],$field[1],$false)
    $probe.Text(' 00')
    Wait-CheckoutCondition 'edited a pending search' {(Get-CheckoutCount 'byte-query-replaced') -gt 0}
    Wait-PageStatus 'stale request cannot repaint old match' 'byte-summary'
    [Threading.Thread]::Sleep(750)
    Test-CheckoutValue (@(Get-PageOffsets).Count) $before 'late result did not switch to the last page'
    Invoke-CheckoutStep 'byte-submit' 'byte-page-error'
    Wait-PageError 'failed query painted before the next edit'
    Invoke-CheckoutClick 'byte-field'
    Wait-PageError 'focused query still shows its error before typing' -Focused
    $probe.Text(' 11')
    Wait-PageStatus 'next edit clears stale error' 'byte-summary'
    Test-CheckoutValue (@(Get-PageOffsets).Count) $before 'editing the failed query did not navigate'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $original 'same HEAD'
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain=v1')) '' 'fixture remains clean'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Page query window did not close cleanly'}
Write-Host "PASS PageQuery $($report.Checks.Count) checks, $($report.Clicks.Count) measured controls."
