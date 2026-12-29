#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$ReadOnly,
    [switch]$CaptureImages,
    [ValidateRange(15,180)][int]$TimeoutSeconds=50
)
# Use only the new checkout and private desktop created by the shared probe.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='DiffRegex'
$report.ReadOnly=[bool]$ReadOnly
$writes=@('暂存选区','暂存此块','取消暂存选区','取消暂存此块','run-action','diff-copy-patch')

function Get-RegexProof {
    @((Invoke-CheckoutGit @('rev-parse','HEAD')),(Invoke-CheckoutGit @('ls-files','--stage','-z')),
      (Invoke-CheckoutGit @('status','--porcelain=v1','-z')),(Get-FileHash -LiteralPath $file).Hash) -join [char]0
}
function Get-RegexViews {
    [RevGroveProbe]::ReadRecords($events) -match '\tdiff-layout rows='
}
function Invoke-RegexStep([string]$Label,[scriptblock]$Action,[int]$Hits,[int]$Rows,[string]$Hint='') {
    $before=@(Get-RegexViews).Count
    & $Action
    # Three source rows, four file headers and a hunk header. An empty input
    # temporarily suspends filtering without changing the toggle.
    $filtered=if ($Rows -eq 8) {'false'} else {'true'}
    Wait-CheckoutCondition $Label {
        $views=@(Get-RegexViews)
        if ($views.Count -le $before -or
            $views[-1] -notmatch "diff-layout rows=$Rows hits=$Hits .*unified=false wrap=false filter=$filtered ") {return $false}
        $v=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if (!$v.Contains('正则') -or !$v.Contains('diff-find-input') -or
            $v.Contains('diff-regex-error') -ne ($Hint -eq 'error') -or
            $v.Contains('diff-regex-empty') -ne ($Hint -eq 'empty')) {return $false}
        foreach ($key in $writes) {if ($v.Contains($key)) {return $false}}
        if ($Rows -eq 0) {return @($v.Keys -match '^diff-cell-\d+$').Count -eq 0}
        if ($Rows -eq 1) {return $v.Contains('diff-cell-1') -and $v.Contains('diff-cell-2') -and !$v.Contains('diff-cell-5')}
        if ($Rows -eq 2) {return $v.Contains('diff-cell-1') -and $v.Contains('diff-cell-2') -and
            $v.Contains('diff-cell-4') -and $v.Contains('diff-cell-5') -and !$v.Contains('diff-cell-8')}
        return $v.Contains('diff-cell-17')
    }
}
function Test-RegexPixels([string]$Name,[int]$Current,[switch]$Single) {
    if (!$CaptureImages) {return}
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-CheckoutCondition "GPU readback for $Name" {!(Test-Path -LiteralPath $flag)}
    $frame=Get-Content "$run\frame.json" -Raw | ConvertFrom-Json -AsHashtable
    if ($frame.Contains('capture_error')) {throw $frame.capture_error}
    Copy-Item -LiteralPath "$run\scene.png" -Destination "$run\$Name.png"
    Copy-Item -LiteralPath $layout -Destination "$run\$Name.layout.json"
    $v=Get-Content "$run\$Name.layout.json" -Raw | ConvertFrom-Json -AsHashtable
    Add-Type -AssemblyName System.Drawing
    $bitmap=[Drawing.Bitmap]::new("$run\$Name.png")
    try {
        foreach ($column in 1,2) {
            if ($Single -and $Current -ne $column) {continue}
            $box=$v["diff-cell-$column"]
            $color=if ($column -eq $Current) {0xffae51} else {0xf3de90}
            $pixels=0
            $scale=$frame.scale
            $x0=[int](($box[0]-$box[2]/2+4)*$scale)
            $x1=[int](($box[0]+$box[2]/2-4)*$scale)
            $y0=[int](($box[1]-$box[3]/2+2)*$scale)
            $y1=[int](($box[1]+$box[3]/2-2)*$scale)
            for ($y=$y0; $y -lt $y1; $y+=3) {
                for ($x=$x0; $x -lt $x1; $x+=3) {
                    if (($bitmap.GetPixel($x,$y).ToArgb() -band 0xffffff) -eq $color) {$pixels++}
                }
            }
            if (!$pixels) {throw "Missing expected highlight in $Name column $column."}
            $report.Checks.Add("$Name column $column highlight pixels $pixels")
        }
    } finally {$bitmap.Dispose()}
}
function Step-RegexHit([int]$Expected,[string]$Button='') {
    $before=Get-CheckoutCount "diff-match $Expected"
    if ($Button) {Invoke-CheckoutClick $Button} else {$probe.Key(0x72)}
    Wait-CheckoutCondition "navigate to $Expected" {(Get-CheckoutCount "diff-match $Expected") -gt $before}
}

function Wait-RegexControls([string]$Label,[string[]]$With,[string[]]$Without) {
    Wait-CheckoutCondition $Label {
        if (!$probe.OwnsWindow()) {return $false}
        $v=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        foreach ($name in $With) {if (!$v.Contains($name)) {return $false}}
        foreach ($name in $Without) {if ($v.Contains($name)) {return $false}}
        return $true
    }
}

function Test-FilteredRegexClick([int]$Column) {
    # The sole filtered pair is split row 6 in the full patch (after
    # four file headers, the hunk header and one context line).
    $cell="diff-cell-$Column"
    $full="diff-cell-$(18+$Column)"
    $blocked=$writes+@('discard-selection','discard-hunk','diff-selection-menu')
    if ($ReadOnly) {$blocked+='暂存文件','recovery'}
    $filtered=@('diff-find-input','仅匹配行',$cell)
    Wait-RegexControls "$cell starts with focus in Find" ($filtered+'text-input-ready') $blocked
    Invoke-CheckoutClick $cell
    Wait-RegexControls "$cell takes focus without enabling partial actions" $filtered ($blocked+'text-input-ready')
    $closed=Get-CheckoutCount 'diff-panel-closed'
    $cleared=Get-CheckoutCount 'diff-selection-cleared visibility'
    $probe.Key(0x1b)
    Wait-RegexControls "Esc restores $full without the filtered click" @('查找','diff-wrap',$full) ($blocked+$filtered)
    Test-CheckoutValue (Get-CheckoutCount 'diff-panel-closed') ($closed+1) "Esc closed Find once on $cell"
    Test-CheckoutValue (Get-CheckoutCount 'diff-selection-cleared visibility') ($cleared+1) "retired the $cell row anchor"
    if (!$ReadOnly) {
        Invoke-CheckoutClick 'recovery'
        Wait-RegexControls "$cell cannot discard a line or hunk" @('discard-files','recovery-close') $blocked
        Invoke-CheckoutClick 'recovery-close'
        Wait-RegexControls "return from discard review to $full" @($full,'暂存文件') ($blocked+'recovery-close')
    }
    Invoke-CheckoutClick $full
    if ($ReadOnly) {
        Wait-RegexControls "$full reselected for reading only" @($full,'diff-selection-menu') ($writes+@('暂存文件','recovery'))
    } else {
        Wait-RegexControls "$full explicit click restores both stage choices" @($full,'diff-selection-menu','暂存选区','暂存此块') @('run-action')
    }
    # Navigation clears the explicit anchor without executing any action.
    Invoke-CheckoutStep 'diff-first-change' 'diff-change 1/1 source=6'
    Wait-RegexControls "$full no longer selected" @($full,'查找') $blocked
    Invoke-RegexStep "reopen the original filtered pair after $cell" {
        Invoke-CheckoutStep '查找' 'diff-find-open'
    } 2 1
}

try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','user.name','Regex Fixture')
    $null=Invoke-CheckoutGit @('config','user.email','regex@example.invalid')
    $null=Invoke-CheckoutGit @('config','core.autocrlf','false')
    $file=Join-Path $repo '查找.st'
    $query='ADC\d+'
    $common="原样 $query ADC0"
    [IO.File]::WriteAllText($file,(@($common,'ADC1 adc2 _ADC3 子ADC4','old tail','') -join [char]10))
    $null=Invoke-CheckoutGit @('add','-A')
    $null=Invoke-CheckoutGit @('commit','-qm','initial','--no-gpg-sign')
    $tail=('测量 ' * 10000)+'终点42'
    [IO.File]::WriteAllText($file,(@($common,'ADC6 [adc7] ADC8x',$tail,'') -join [char]10))
    $original=Get-RegexProof
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    if ($CaptureImages) {$start.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run}
    $probe.Start($start,$repo,[bool]$ReadOnly)
    Wait-CheckoutCondition 'private checkout opened' {(Get-CheckoutCount 'history-complete') -gt 0}
    Invoke-CheckoutStep 'local' 'local-open'
    Wait-CheckoutCondition 'local split diff ready' {
        $views=@(Get-RegexViews)
        (Get-CheckoutRegion 'diff-cell-23') -and $views.Count -gt 0 -and $views[-1] -match 'rows=8 hits=0 .*unified=false'
    }
    Invoke-CheckoutStep '查找' 'diff-find-open'
    Invoke-RegexStep 'default search treats the expression literally' {
        Send-CheckoutFieldText 'diff-find-input' '正则' $query
    } 1 8
    Invoke-RegexStep 'same text as a Unicode regex' {Invoke-CheckoutClick '正则'} 8 8
    Invoke-RegexStep 'word boundaries exclude identifiers' {Invoke-CheckoutClick '整词'} 5 8
    Invoke-RegexStep 'case sensitivity removes lower-case hits' {Invoke-CheckoutClick 'Aa'} 3 8
    Invoke-RegexStep 'changed rows only' {Invoke-CheckoutClick '仅改动'} 2 8
    Invoke-RegexStep 'filter retains exactly one pair' {Invoke-CheckoutClick '仅匹配行'} 2 1
    Test-RegexPixels 'first' 1
    Step-RegexHit 2
    Test-RegexPixels 'second' 2
    Step-RegexHit 1
    Step-RegexHit 2 '↑'
    Step-RegexHit 1 '↓'

    Test-FilteredRegexClick 1
    Test-FilteredRegexClick 2

    # Both expressions have two hits. The new one spans two pairs (old
    # tail, then ADC6). A stale F3 would wrap from the previous 2 to 1.
    Step-RegexHit 2
    $suffix=' \[.*|old'
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    Invoke-RegexStep 'editing then pressing F3 retains two hits on two distinct pairs' {
        Send-CheckoutFieldText 'diff-find-input' '正则' $suffix
        $probe.Key(0x72)
    } 2 2
    Wait-CheckoutCondition 'F3 moved on the edited expression' {
        @([RevGroveProbe]::ReadRecords($events) | Select-Object -Skip $offset | Where-Object {$_ -match '\tdiff-match \d+$'}).Count -gt 0
    }
    Test-RegexPixels 'edited' 2 -Single
    Step-RegexHit 1
    $report.RapidFind=@(foreach ($record in ([RevGroveProbe]::ReadRecords($events) | Select-Object -Skip $offset)) {
        if ($record -match '\tdiff-match-deferred$') {'queued'}
        elseif ($record -match '\tdiff-layout rows=2 hits=2 .*filter=true ') {'ready'}
        elseif ($record -match '\tdiff-match (\d+)$') {$Matches[1]}
    })
    Test-CheckoutValue ($report.RapidFind -join ',') 'queued,ready,2,1' 'only the new projection consumes the queued F3, then wraps'

    Invoke-RegexStep 'invalid expression clears the previous results' {
        Send-CheckoutFieldText 'diff-find-input' '正则' '['
    } 0 0 'error'
    $moves=@([RevGroveProbe]::ReadRecords($events) -match '\tdiff-match \d+').Count
    $probe.Key(0x72)
    Invoke-RegexStep 'clearing invalid input restores the unfiltered reader' {
        foreach ($unused in 1..($query.Length+$suffix.Length+1)) {$probe.Key(8)}
    } 0 8
    Test-CheckoutValue @([RevGroveProbe]::ReadRecords($events) -match '\tdiff-match \d+').Count $moves 'invalid F3 was discarded'
    Invoke-RegexStep 'zero-width anchors have their own hint' {
        Send-CheckoutFieldText 'diff-find-input' '正则' '^'
    } 0 0 'empty'
    Invoke-RegexStep 'zero-width feedback clears on edit' {$probe.Key(8)} 0 8
    Invoke-RegexStep 'anchored CJK match at the long row end' {
        Send-CheckoutFieldText 'diff-find-input' '正则' '终点\d+$'
    } 1 1
    Step-RegexHit 1
    Test-RegexPixels 'tail' 2 -Single
    Invoke-RegexStep 'switching back to literal removes the regex match' {Invoke-CheckoutClick '正则'} 0 0
    Invoke-CheckoutStep 'leave-diff-input' 'diff-panel-closed'
    Wait-CheckoutCondition 'closing find restores source without a partial selection' {
        $v=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        foreach ($key in $writes) {if ($v.Contains($key)) {return $false}}
        $v.Contains('diff-cell-23') -and $v.Contains('查找') -and !$v.Contains('diff-find-input')
    }
    if ((Get-RegexProof) -cne $original -or @([RevGroveProbe]::ReadRecords($events) -match '\t(write-|error )').Count) {
        throw 'Unexpected repository change or application error.'
    }
    $report.Checks.Add('HEAD, index entries, status and source bytes unchanged')
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {Stop-CheckoutWindow}
if (!$report.Passed) {throw 'Regex fixture did not close cleanly.'}
Write-Host "PASS DiffRegex $($report.Checks.Count) checks, $($report.Clicks.Count) controls."
