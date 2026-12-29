#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$ReadOnly,
    [switch]$CaptureImages,
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)

# Private window messages only. Select through the same command as Ctrl+A.
# Do not send system keys or invoke a command that touches the clipboard.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='DiffSelectionAll'
$report.ReadOnly=[bool]$ReadOnly
$report.Selections=[ordered]@{}
$report.Divider=[ordered]@{}
$partial=@('暂存选区','暂存此块','取消暂存选区','取消暂存此块','discard-selection','discard-hunk')
$popup=@('diff-copy-text','diff-select-visible')

function New-SelectionFixture {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $old=@('BEGIN',('旧侧'+[char]9+'甲'),'ctx-a','ctx-b','ctx-c','hidden middle','ctx-d','ctx-e','ctx-f','旧侧乙','END')
    $new=@($old[0],("MATCH-甲"+[char]9+'新侧'),('extra 👩‍💻 中 '*56))+$old[2..8]+@('MATCH-乙 新侧',$old[10])
    $file=Join-Path $repo 'sample.rs'
    [IO.File]::WriteAllText($file,($old -join [char]10)+[char]10)
    $null=Invoke-CheckoutGit @('add','--','sample.rs')
    $null=Invoke-CheckoutGit @('-c','user.name=Selection fixture','-c','user.email=selection@example.invalid',
        'commit','-q','--no-gpg-sign','-m','Original text')
    [IO.File]::WriteAllText($file,($new -join [char]10)+[char]10)
    $patch=Invoke-CheckoutGit @('diff','--no-color','--no-ext-diff','--no-textconv','--full-index','-U3','--','sample.rs')
    $raw=$patch -split '\r?\n'
    # Git may repeat the omitted source text as a heading after the second @@.
    if ($raw.Count -ne 19 -or $raw[4] -notlike '@@ -1,5 +1,6 @@*' -or $raw[12] -notlike '@@ -7,5 +8,5 @@*' -or
        $raw[6] -cne ('-'+$old[1]) -or $raw[7] -cne ('+'+$new[1]) -or $raw[8] -cne ('+'+$new[2]) -or
        $raw[16] -cne ('-'+$old[9]) -or $raw[17] -cne ('+'+$new[10]) -or $raw -ccontains ' hidden middle') {
        throw 'Unexpected Git hunk or pane geometry.'
    }
    $report.Checks.Add('Git confirms two hunks, one-sided padding and an omitted context row')
    return @{
        File=$file
        Left=$old[0..4]+$old[6..10]
        Right=$new[0..5]+$new[7..11]
        Unified=@($old[0],$old[1],$new[1],$new[2])+$old[2..4]+$old[6..9]+@($new[10],$old[10])
        LeftHits=@($old[1],$old[9])
        RightHits=@($new[1],$new[10])
    }
}

function Wait-SelectionFrame([string]$Label,[string[]]$With,[string[]]$Without=@()) {
    Wait-CheckoutCondition $Label {
        if (!$probe.OwnsWindow()) {return $false}
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        foreach ($name in $With) {if (!$v.Contains($name)) {return $false}}
        foreach ($name in $Without) {if ($v.Contains($name)) {return $false}}
        return $true
    }
}

function Wait-SelectionDivider(
    [string]$Name,[ValidateSet('Equal','Left','Right')][string]$Narrow,[switch]$Wrapped
) {
    $state=[ordered]@{}
    $report.Divider[$Name]=$state
    Wait-CheckoutCondition "$Name pane widths, divider and padding agree" {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $row=6
        if ($Wrapped) {
            # The full-index header can itself wrap. Follow the first
            # edited pair after the hunk title and the short BEGIN row.
            $records=@([RevGroveProbe]::ReadRecords($events)|Where-Object {$_ -match '\tdiff-layout rows='})
            if (!$records.Count -or $records[-1] -notmatch '\tdiff-layout rows=\d+ hits=0 .*unified=false wrap=true filter=false hidden=(\d+)') {return $false}
            $row=[int]$Matches[1]+2
        }
        $left=$v['diff-cell-'+(3*$row+1)]
        $right=$v['diff-cell-'+(3*$row+2)]
        if (!$left -or !$right) {return $false}
        $state.Left=$left
        $state.Right=$right
        if ($Narrow -eq 'Equal' -and [math]::Abs($left[2]-$right[2]) -gt 2) {return $false}
        if ($Wrapped) {return !($v.Keys -like 'diff-divider-*')}
        $grip=$v['diff-divider-6']
        $extra=$v['diff-cell-23']
        if (!$grip -or !$extra -or $v.Contains('diff-divider-4')) {return $false}
        $state.Grip=$grip
        $state.Addition=$extra
        # The measured cell interiors exclude the side borders. Allow
        # logical-pixel rounding at different Windows DPI scales.
        if ([math]::Abs($left[0]+$left[2]/2-$grip[0]) -gt 4 -or
            [math]::Abs($right[0]-$right[2]/2-$grip[0]) -gt 4 -or
            [math]::Abs($right[2]-$extra[2]) -gt 2 -or
            [math]::Abs($right[0]-$extra[0]) -gt 2) {return $false}
        if ($Name -eq 'Initial') {return $left[2] -gt 180}
        $initial=$report.Divider.Initial
        if ([math]::Abs($left[2]+$right[2]-$initial.Left[2]-$initial.Right[2]) -gt 3) {return $false}
        if ($Narrow -eq 'Equal') {return [math]::Abs($grip[0]-$initial.Grip[0]) -le 2}
        $small=if ($Narrow -eq 'Left') {$left} else {$right}
        return $small[2] -ge 163 -and $small[2] -le 170
    }
}

function Move-SelectionDivider([ValidateSet('Left','Right')][string]$Narrow) {
    $grip=Get-CheckoutRegion 'diff-divider-6'
    $x=if ($Narrow -eq 'Left') {
        $left=Get-CheckoutRegion 'diff-cell-19'
        [int]($left[0]-$left[2]/2+12)
    } else {
        $right=Get-CheckoutRegion 'diff-cell-20'
        [int]($right[0]+$right[2]/2-12)
    }
    $probe.Pointer(0x200,$grip[0],$grip[1],0)
    $probe.Pointer(0x201,$grip[0],$grip[1],1)
    try {
        [Threading.Thread]::Sleep(90)
        $probe.Pointer(0x200,$x,$grip[1],1)
        Wait-SelectionDivider "Holding$Narrow" $Narrow
    } finally { $probe.Pointer(0x202,$x,$grip[1],0) }
}

function Get-SelectionSignature([string[]]$Rows) {
    $text=$Rows -join [Environment]::NewLine
    $bytes=[Text.Encoding]::UTF8.GetBytes($text)
    $check=[long]0
    foreach ($n in $bytes) {$check=($check*131+$n) -band 4294967295L}
    $tabs=[regex]::Matches($text,'\t').Count
    return "diff-select-visible-copy bytes=$($bytes.Length) tabs=$tabs crlf=$($Rows.Count-1) check=$check"
}

function Test-VisibleSelection(
    [string]$Name,[string]$Cell,[ValidateSet('Left','Right','Unified')][string]$Side,
    [int]$First,[int]$Last,[string[]]$Rows,[switch]$Toolbar,[switch]$Filtered
) {
    $controls=if ($Filtered) {@('仅匹配行','diff-find-input')} else {@('diff-wrap','diff-selection-menu')}
    $id=if ($Toolbar) {'diff-selection-menu'} else {$Cell}
    Wait-SelectionFrame "$Name source ready" @($id,$Cell,'diff-map') $popup
    $prior=Get-CheckoutCount 'diff-menu'
    Invoke-CheckoutClick $id -Secondary:(!$Toolbar)
    Wait-CheckoutCondition "$Name new reader menu" {(Get-CheckoutCount 'diff-menu') -gt $prior}
    $blocked=$partial+@('file-stage','file-discard','patch-submit')
    if ($ReadOnly) {$blocked+='暂存文件','recovery'}
    if ($Filtered) {$blocked+='diff-copy-patch'}
    Wait-SelectionFrame "$Name reader actions only" $popup $blocked
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    Invoke-CheckoutClick 'diff-select-visible'
    $evidence=[ordered]@{}
    $report.Selections[$Name]=$evidence
    Wait-CheckoutCondition "$Name new selection trace" {
        $records=[RevGroveProbe]::ReadRecords($events)
        for ($i=$offset; $i -lt $records.Count; $i++) {
            $entry=($records[$i] -split [char]9)[-1]
            if ($entry.StartsWith('diff-select-visible side=')) {$evidence.Range=$entry}
            if ($entry.StartsWith('diff-select-visible-copy ')) {$evidence.Signature=$entry}
        }
        $evidence.Contains('Range') -and (!$CaptureImages -or $evidence.Contains('Signature'))
    }
    $tail=[Text.Encoding]::UTF8.GetByteCount($Rows[-1])
    Test-CheckoutValue $evidence.Range "diff-select-visible side=$Side source=$First.0..$Last.$tail writable=false" "$Name exact pane, range and read-only state"
    Wait-SelectionFrame "$Name no partial write controls" ($controls+@($Cell)) ($blocked+$popup)
    if ($CaptureImages) {
        Test-CheckoutValue $evidence.Signature (Get-SelectionSignature $Rows) "$Name exact UTF-8 copy bytes, tabs and CRLF"
        $flag=Join-Path $run 'snapshot.request'
        [IO.File]::WriteAllText($flag,'image')
        Wait-CheckoutCondition "$Name rendered" {!(Test-Path -LiteralPath $flag)}
        $frame=Get-Content -LiteralPath "$run\frame.json" -Raw|ConvertFrom-Json -AsHashtable
        if ($frame.Contains('capture_error')) {throw $frame.capture_error}
        Copy-Item -LiteralPath "$run\scene.png" -Destination "$run\$Name.png"
    }
}

try {
    $fixture=New-SelectionFixture
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    $index=Invoke-CheckoutGit @('ls-files','--stage','-z')
    $work=(Get-FileHash -LiteralPath $fixture.File).Hash
    $status=Invoke-CheckoutGit @('status','--porcelain=v1','-z')
    $info=New-CheckoutProcess $exe
    $info.Environment['REVGROVE_DATA_DIR']="$run\data"
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_TIMINGS']=$events
    if ($CaptureImages) {$info.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run}
    $probe.Start($info,$repo,[bool]$ReadOnly)
    Wait-CheckoutCondition 'private history ready' {(Get-CheckoutCount 'history-complete') -gt 0}
    Invoke-CheckoutStep 'local' 'local-open'
    Wait-CheckoutCondition 'two-hunk local split layout ready' {
        [RevGroveProbe]::ReadShared($events) -match '\tdiff-layout rows=17 hits=0 .*unified=false wrap=false filter=false'
    }
    Wait-SelectionFrame 'paired change with extra addition' @('diff-cell-19','diff-cell-20','diff-cell-23','diff-map') ($popup+$partial)
    Wait-SelectionDivider 'Initial' Equal
    Move-SelectionDivider Left
    Wait-SelectionFrame 'resizing creates no row or write selection' @('diff-wrap') ($partial+@('diff-selection-menu'))
    Invoke-CheckoutClick 'diff-wrap'
    Wait-SelectionDivider 'Wrapped' Equal -Wrapped
    Invoke-CheckoutClick 'diff-wrap'
    Wait-SelectionDivider 'Restored' Left
    Invoke-CheckoutClick 'diff-cell-20'
    if ($ReadOnly) {
        Wait-SelectionFrame 'read-only mode exposes no staging' @('diff-selection-menu') ($partial+@('暂存文件','recovery'))
    } else {
        Wait-SelectionFrame 'an explicit changed row initially permits local actions' @('diff-selection-menu','暂存文件','暂存选区','暂存此块')
    }
    Move-SelectionDivider Right
    if ($ReadOnly) {
        Wait-SelectionFrame 'resized read-only row has no staging' @('diff-selection-menu') $partial
    } else {
        Wait-SelectionFrame 'resized row keeps its explicit selection' @('diff-selection-menu','暂存选区','暂存此块')
    }
    Test-VisibleSelection 'new-side' 'diff-cell-20' Right 5 18 $fixture.Right -Toolbar
    Test-VisibleSelection 'old-side' 'diff-cell-19' Left 5 18 $fixture.Left
    $grip=Get-CheckoutRegion 'diff-divider-6'
    $probe.Click($grip[0],$grip[1],$false)
    $probe.Click($grip[0],$grip[1],$false)
    Wait-SelectionDivider 'DoubleClick' Equal
    Wait-SelectionFrame 'reset keeps text selection read-only' @('diff-selection-menu') $partial
    Test-CheckoutValue (Get-CheckoutCount 'diff-text-selected') 0 'divider presses never become source drags'
    if (!$ReadOnly) {
        Invoke-CheckoutClick 'recovery'
        Wait-SelectionFrame 'no selected-line or hunk discard' @('discard-files','recovery-close') $partial
        Invoke-CheckoutClick 'recovery-close'
        Wait-SelectionFrame 'back to source' @('查找','diff-map') @('discard-files','recovery-close')
    }
    Invoke-CheckoutStep '查找' 'diff-find-open'
    Send-CheckoutFieldText 'diff-find-input' '仅匹配行' 'MATCH'
    Wait-CheckoutCondition 'two matches on the new side' {
        [RevGroveProbe]::ReadShared($events) -match '\tdiff-layout rows=17 hits=2 .*unified=false wrap=false filter=false'
    }
    Invoke-CheckoutClick '仅匹配行'
    Wait-SelectionFrame 'two pairs survive filtering' @('diff-cell-1','diff-cell-2','diff-cell-4','diff-cell-5') @('diff-cell-8','diff-cell-20')
    Test-VisibleSelection 'filtered-old' 'diff-cell-1' Left 6 16 $fixture.LeftHits -Filtered
    Test-VisibleSelection 'filtered-new' 'diff-cell-2' Right 7 17 $fixture.RightHits -Filtered
    Invoke-CheckoutStep 'leave-diff-input' 'diff-selection-cleared visibility'
    Wait-SelectionFrame 'revealed rows invalidate prior selection' @('diff-first-change','单栏') ($partial+@('diff-selection-menu','仅匹配行'))
    Invoke-CheckoutStep 'diff-first-change' 'diff-change 1/2 source=6'
    Invoke-CheckoutClick '单栏'
    Wait-SelectionFrame 'unified text ready' @('diff-cell-18','diff-cell-21','diff-wrap','diff-map') @('diff-cell-19','diff-cell-20','diff-divider-6')
    $wrap=@{}
    Invoke-CheckoutClick 'diff-wrap'
    Wait-CheckoutCondition 'unified text wraps long insertion' {
        $records=@([RevGroveProbe]::ReadRecords($events)|Where-Object {$_ -match '\tdiff-layout rows='})
        if (!$records.Count -or $records[-1] -notmatch '\tdiff-layout rows=(\d+) hits=0 .*unified=true wrap=true filter=false hidden=(\d+)') {return $false}
        # The hidden full-index header may itself wrap. The first deletion
        # follows a hunk title and a single short context line.
        $wrap.Cell='diff-cell-'+(3*([int]$Matches[2]+2))
        return [int]$Matches[1]-[int]$Matches[2] -gt 15
    }
    Test-VisibleSelection 'wrapped-unified' $wrap.Cell Unified 5 18 $fixture.Unified
    $report.ExitCode=Close-CheckoutPhase 'selection'
    if ([RevGroveProbe]::ReadShared($events) -match '\t(write-|error )') {throw 'Unexpected write or application error.'}
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','--stage','-z')) $index 'index entries unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath $fixture.File).Hash $work 'source bytes unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain=v1','-z')) $status 'working tree status unchanged'
    if ($ReadOnly) {
        if ((Test-Path "$run\data\session.json") -or (Test-Path "$run\data\recovery")) {throw 'Read-only session or recovery write.'}
        $report.Checks.Add('no session or recovery writes after read-only window exit')
    }
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Selection window did not close normally.'}
Write-Host "PASS DiffSelectionAll $($report.Checks.Count) checks, $($report.Clicks.Count) measured controls."
