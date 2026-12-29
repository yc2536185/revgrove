#Requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RustExe,
    [switch]$Diagnostics,
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)
# Standard releases inspect only painted controls. With -Diagnostics, also
# verify the exact formatted byte sequence before any clipboard operation.
# Never click a clipboard action or send a copy chord.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='PageSelection'
$report.Diagnostics=[bool]$Diagnostics
$pageWrites=@('暂存选区','暂存此块','取消暂存选区','取消暂存此块','暂存文件','取消暂存文件','plan-confirm')
function Wait-SelectionFrame([string]$Label,[string[]]$Visible,[string[]]$Absent=@()) {
    Wait-CheckoutCondition $Label {
        if ($Diagnostics -and (Get-CheckoutCount 'byte-page-error') -gt 0) {throw "Page request failed during $Label. See $events"}
        if (!(Test-Path -LiteralPath $layout)) {return $false}
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        foreach ($id in $Visible) {if (!$frame.Contains($id)) {return $false}}
        foreach ($id in $Absent) {if ($frame.Contains($id)) {return $false}}
        return $true
    }
}
function Send-SelectionText([string]$Value,[switch]$Jump) {
    # Search and jump share the field and submit IDs. Only search offers a
    # scope and previous match. Check the focused field in that same panel.
    $search=!$Jump.IsPresent
    Wait-CheckoutCondition "focused byte editor, search=$search" {
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $box=$frame['byte-field']
        $ready=$frame['text-input-ready']
        $frame.Contains('byte-submit') -and $frame.Contains('byte-close') -and !$frame.Contains('byte-cancel') -and
            $frame.Contains('byte-scope') -eq $search -and $frame.Contains('byte-prev-hit') -eq $search -and
            $box -and $ready -and $box.Count -eq 4 -and $ready.Count -eq 4 -and
            [Math]::Abs($box[0]-$ready[0])+2 -le $box[2]/2 -and
            [Math]::Abs($box[1]-$ready[1])+2 -le $box[3]/2
    }
    Send-CheckoutFieldText 'byte-field' 'byte-submit' $Value
}
function Test-PageCheck([int]$Side,[int]$Offset,[int]$Length,[string]$Content) {
    $mark=@("byte-target-$Side","byte-from-$Offset","byte-length-$Length")
    Wait-SelectionFrame "painted side $Side, offset $Offset, $Length bytes, no write controls" ($mark+'byte-check') ($pageWrites+'byte-verified')
    if ($Diagnostics) {
        $raw=[Text.Encoding]::UTF8.GetBytes($Content)
        $hash=[long]0
        foreach ($b in $raw) { $hash=(($hash*131)+$b) % 4294967296L }
        $event='byte-checked side={0} offset=0x{1:X} length={2} utf8={3} check={4}' -f $Side,$Offset,$Length,$raw.Length,$hash
        $before=Get-CheckoutCount $event
    }
    Invoke-CheckoutClick 'byte-check'
    Wait-SelectionFrame "review shown for side $Side, offset $Offset" ($mark+'byte-verified') $pageWrites
    if ($Diagnostics) {
        Wait-CheckoutCondition "verified $event" { (Get-CheckoutCount $event) -gt $before }
    }
}
function Wait-PageSelection([string]$Name) {
    Wait-SelectionFrame "visible selection $Name" @($Name,'byte-check','byte-offset','byte-copy') 'byte-cancel'
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Page selection fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','fixture@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $file=Join-Path $repo '选择.bin'
    $old='旧'+[char]9+'A'+[Environment]::NewLine
    $new='新'+[char]9+'B'+[Environment]::NewLine
    $le=[Text.UnicodeEncoding]::new($false,$true)
    $be=[Text.UnicodeEncoding]::new($true,$true)
    $query='跨页'
    foreach ($little in @($true,$false)) {
        $line=if ($little) {$old} else {$new}
        $codec=if ($little) {$le} else {$be}
        $body=$line+('x'*(16382-$line.Length))+$query+' tail'
        [IO.File]::WriteAllText($file,$body,$codec)
        $null=Invoke-CheckoutGit @('add','--','选择.bin')
        $null=Invoke-CheckoutGit @('commit','--quiet','--no-gpg-sign','-m',"endianness $little")
    }
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    if ($Diagnostics) {
        $start.Environment['REVGROVE_TIMINGS']=$events
        $start.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run
    }
    $probe.Start($start,$repo,$true)
    $both=@('byte-page-1','byte-row-old-0','byte-row-new-0')
    Wait-SelectionFrame 'mixed BOM viewer open with no copy target' $both 'byte-copy'
    foreach ($side in 0,1) {
        $row=if (!$side) {'byte-row-old-0'} else {'byte-row-new-0'}
        $line=if (!$side) {$old} else {$new}
        Invoke-CheckoutClick $row
        Wait-PageSelection 'byte-selection'
        Test-PageCheck $side 0 (2+2*$line.Length) $line
    }
    Invoke-CheckoutClick 'byte-search'
    Send-SelectionText $query
    Invoke-CheckoutClick 'byte-submit'
    Wait-PageSelection 'byte-hit'
    Test-PageCheck 1 32766 4 $query
    Invoke-CheckoutClick 'byte-side'
    Wait-SelectionFrame 'switching sides clears hit and copy' 'byte-summary' @('byte-check','byte-hit','byte-copy')
    Invoke-CheckoutClick 'byte-submit'
    Wait-PageSelection 'byte-hit'
    Test-PageCheck 0 32766 4 $query
    Invoke-CheckoutClick 'byte-close'
    Invoke-CheckoutClick 'byte-next'
    Wait-SelectionFrame 'continued to second page' 'byte-page-2'
    Wait-PageSelection 'byte-hit'
    Test-PageCheck 0 32766 4 $query
    Invoke-CheckoutClick 'byte-mode'
    Wait-SelectionFrame 'changed encoding clears all transfers' 'byte-mode-Hex' @('byte-offset','byte-copy','byte-check','byte-cancel')
    Invoke-CheckoutClick 'byte-search'
    $hex=[BitConverter]::ToString($le.GetBytes($query)).Replace('-',' ')
    Send-SelectionText $hex
    Invoke-CheckoutClick 'byte-submit'
    Wait-PageSelection 'byte-hit'
    Test-PageCheck 0 32766 4 $hex
    Invoke-CheckoutClick 'byte-close'
    Invoke-CheckoutClick 'byte-jump'
    Send-SelectionText '0x8001' -Jump
    Invoke-CheckoutClick 'byte-submit'
    Wait-SelectionFrame 'direct byte jump offers offset only' @('byte-hit','byte-offset','byte-check') 'byte-copy'
    Test-PageCheck 0 32769 1 '0x8001'
    Invoke-CheckoutClick 'byte-close'
    Wait-SelectionFrame 'closing jump preserves only the placed address' @('byte-page-2','byte-from-32769','byte-offset') 'byte-copy'
    Invoke-CheckoutClick '新版'
    Wait-SelectionFrame 'hiding the target side drops the byte jump' 'byte-summary' @('byte-offset','byte-hit','byte-verified')
    Invoke-CheckoutClick 'byte-prev'
    Invoke-CheckoutClick '并排'
    Wait-SelectionFrame 'first page returns with both sides visible' $both 'byte-copy'
    Invoke-CheckoutClick 'byte-row-old-0'
    Wait-PageSelection 'byte-selection'
    Invoke-CheckoutClick '新版'
    Wait-SelectionFrame 'hiding the selected source clears row selection' 'byte-row-new-0' @('byte-row-old-0','byte-selection','byte-check')
    Invoke-CheckoutClick 'byte-row-new-0'
    Wait-PageSelection 'byte-selection'
    $probe.Key(0x1b)
    Wait-SelectionFrame 'Escape returns to the same page without a selection' @('byte-summary','byte-page-1') ($pageWrites+@('byte-copy','byte-offset'))
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain=v1')) '' 'index and worktree clean'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Byte selection window did not close cleanly'}
Write-Host "PASS PageSelection $($report.Checks.Count) checks, $($report.Clicks.Count) controls."
