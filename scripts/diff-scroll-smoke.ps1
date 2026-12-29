# Called by diff-smoke.ps1 on its isolated desktop. Pointer positions are
# relative to the application's measured client cells, never the foreground.
if (!(Get-Variable -Name probe -ErrorAction Ignore) -or !$probe.OwnsWindow()) {
    throw 'Run diff-smoke.ps1 -Case DiffScroll.'
}
$report.Scale=$probe.PixelScale()
$report.Drags=[Collections.Generic.List[object]]::new()
$report.SourceDrags=[Collections.Generic.List[object]]::new()
$report.Horizontal=[ordered]@{}
$strictUtf8=[Text.UTF8Encoding]::new($false,$true)

function Test-DiffThumb([string] $Mode) {
    $state=[ordered]@{}
    $report.Horizontal[$Mode]=$state
    # Use the measured bar, independent of the text width or the user's DPI.
    $probe.Key(0x24) # Home
    Wait-DiffCheck "$Mode horizontal track ends before the rail and map" {
        $v=Get-DiffLayout
        $bar=$v['diff-horizontal']
        $knob=$v['diff-thumb']
        $rail=$v['rail-patch']
        $map=$v['diff-map']
        if (!$bar -or !$knob -or !$rail -or !$map -or $knob[2] -lt 12 -or $bar[2]-$knob[2] -lt 30 -or
            [Math]::Abs($bar[0]+$bar[2]/2-$rail[0]+$rail[2]/2) -gt 2 -or
            [Math]::Abs($rail[0]+$rail[2]/2-$map[0]+$map[2]/2) -gt 2 -or
            [Math]::Abs($bar[0]-$bar[2]/2-$knob[0]+$knob[2]/2) -gt 2) {return $false}
        $state.Track=$bar
        $state.Start=$knob
        return $true
    }
    $bar=$state.Track
    $knob=$state.Start
    $x=[int]($knob[0]+$knob[2]/4)
    $y=$bar[1]
    $dx=[Math]::Min(60,[int](($bar[2]-$knob[2])/3))
    $probe.Pointer(0x200,$x,$y,0)
    $probe.Pointer(0x201,$x,$y,1)
    try {
        Wait-DiffCheck "$Mode thumb stays put on off-center press" {
            $state.Down=(Get-DiffLayout)['diff-thumb-pressed']
            $state.Down -and [Math]::Abs($state.Down[0]-$knob[0]) -le 1
        }
        $probe.Pointer(0x200,($x+$dx),($y-26),1)
        Wait-DiffCheck "$Mode thumb follows pointer above the track" {
            $state.Moved=(Get-DiffLayout)['diff-thumb-pressed']
            $state.Moved -and [Math]::Abs($state.Moved[0]-$knob[0]-$dx) -le 2
        }
    } finally {
        $probe.Pointer(0x202,($x+$dx),($y-26),0)
    }
    Wait-DiffCheck "$Mode release keeps the grab point" {
        $v=Get-DiffLayout
        $state.Up=$v['diff-thumb']
        !$v.Contains('diff-thumb-pressed') -and $state.Up -and [Math]::Abs($state.Up[0]-$state.Moved[0]) -le 1
    }
    foreach ($sign in 1,-1) {
        $edge=$bar[0]+$sign*$bar[2]/2
        $probe.Click([int]($edge-3*$sign),$y,$false)
        Wait-DiffCheck "$Mode empty track reaches endpoint $sign" {
            $v=Get-DiffLayout
            $end=$v['diff-thumb']
            if (!$end -or $v.Contains('diff-thumb-pressed') -or
                [Math]::Abs($end[0]+$sign*$end[2]/2-$edge) -gt 2) {return $false}
            $state["Endpoint$sign"]=$end
            return $true
        }
    }
}

function Get-SourceDragSample([string]$Name,[string]$From,[string]$To) {
    # One read covers both panes on each of the first two source rows.
    # Compare each cell with itself across polls; pane widths may differ.
    $state=@{Last='';Polls=0}
    Wait-DiffCheck "source rows painted $From to $To for $Name" {
        $v=Get-DiffLayout
        $state.Polls++
        # This fixture uses the default map. It only appears in the prepared
        # reader, after the initial full-width fallback cells have moved.
        if (!$v.Contains('diff-map')) {
            $state.Last=''
            return $false
        }
        $cells=[ordered]@{}
        foreach ($id in 'diff-cell-16','diff-cell-17','diff-cell-19','diff-cell-20') {
            $box=$v[$id]
            if (!$box -or $box.Count -ne 4 -or $box[3] -lt 12) {
                $state.Last=''
                return $false
            }
            $cells[$id]=$box
        }
        $signature=(($cells.Values | ForEach-Object {$_ -join ','}) -join '/')+'/'+($v['diff-map'] -join ',')
        if ($state.Last -cne $signature) {
            $state.Last=$signature
            return $false
        }
        $state.Cells=$cells
        $state.Map=$v['diff-map']
        return $true
    }
    return [ordered]@{Name=$Name;From=$From;To=$To;Cells=$state.Cells;Map=$state.Map;Polls=$state.Polls}
}

function Get-DragRows([int] $Column) {
    $v=Get-DiffLayout
    $ids=@($v.Keys | Where-Object {
        $_ -match '^diff-cell-\d+$' -and $v[$_][3] -gt 4 -and
        ($Column -lt 0 -or ([int]($_ -replace '^diff-cell-',''))%3 -eq $Column)
    } | Sort-Object { $v[$_][1] })
    foreach ($id in $ids) { ,$v[$id] }
}

function Test-DragText([string] $Name, [int] $Column, [int] $Count, [int] $ExpectedByte = -1) {
    Wait-DiffEvent 'diff-drag mode=' $Count
    $log=Read-ProbeFile $timing
    $hit=([regex]::Matches($log,'diff-drag mode=(Text|Lines) side=(Left|Right|Unified) source=(\d+)\.(\d+)\.\.(\d+)\.(\d+) writable=(true|false)'))[-1]
    $g=$hit.Groups
    $side=@('Unified','Left','Right')[$Column]
    $lo=[int]$g[3].Value
    $start=[int]$g[4].Value
    $hi=[int]$g[5].Value
    $end=[int]$g[6].Value
    if ($g[2].Value -cne $side -or $g[7].Value -cne 'false' -or $lo -lt 5 -or $hi -gt 364 -or
        ($Column -eq 1 -and $hi -ge 185) -or ($Column -eq 2 -and $lo -lt 185) -or
        ($ExpectedByte -ge 0 -and ($start -ne 0 -or $end -ne $ExpectedByte -or $hi-$lo -ne 1))) {
        throw "Invalid geometry $Name $($hit.Value)"
    }
    $parts=foreach ($i in $lo..$hi) {
        $line=if ($i -lt 185) { $ScrollRows.old[$i-5] } else { $ScrollRows.new[$i-185] }
        $raw=$strictUtf8.GetBytes($line)
        $a=if ($i -eq $lo) { $start } else {0}
        $b=if ($i -eq $hi) { $end } else {$raw.Length}
        $strictUtf8.GetString($raw,$a,$b-$a)
    }
    $text=$parts -join [Environment]::NewLine
    $bytes=$strictUtf8.GetBytes($text)
    if ($CaptureImages) {
        $check=[long]0
        foreach ($b in $bytes) { $check=($check*131+$b) -band 4294967295L }
        $tabs=[regex]::Matches($text,'\t').Count
        $expected="diff-drag-copy bytes=$($bytes.Length) tabs=$tabs crlf=$($hi-$lo) check=$check"
        Wait-DiffEvent 'diff-drag-copy bytes=' $Count
        $actual=([regex]::Matches((Read-ProbeFile $timing),'diff-drag-copy[^\r\n]+'))[-1].Value
        if ($actual -cne $expected) { throw "Unexpected selection for $Name. Expected $expected. Saw $actual." }
    }
    $report.Drags.Add(@{Name=$Name;Source=$hit.Value;Bytes=$bytes.Length;Lo=$lo;Hi=$hi;FromByte=$start;ToByte=$end})
    $report.Checks["pane and source offsets $Name"]=$true
}

function Invoke-EdgeDrag([string]$Name,[int]$Column,[bool]$Down,[bool]$Outside,[bool]$Cross=$false) {
    $all=@(Get-DragRows -1)
    $rows=@(Get-DragRows $Column)
    if ($rows.Count -lt 5) { throw "Not enough rows in $Name." }
    $a=if ($Down) { $rows[2] } else { $rows[-3] }
    $x=[int]($a[0]-$a[2]/2+$(if ($Column -eq 0) {147} else {93}))
    $end=$x+27
    $delta=if ($Outside) {17} else {-2}
    $y=if ($Down) {[int]($all[-1][1]+$all[-1][3]/2+$delta)} else {[int]($all[0][1]-$all[0][3]/2-$delta)}
    $y=[math]::Clamp($y,1,[int]$probe.ClientSizeDips()[1]-1)
    $count=([regex]::Matches((Read-ProbeFile $timing),'diff-drag mode=')).Count+1
    $before=Get-LastPatchRange
    $probe.Pointer(0x200,$x,$a[1],0)
    $probe.Pointer(0x201,$x,$a[1],1)
    [Threading.Thread]::Sleep(85)
    $probe.Pointer(0x200,$end,$y,1)
    Wait-DiffCheck "scroll without repeated pointer movement $Name" {
        $after=Get-LastPatchRange
        if ($Down) { $after[0] -ge $before[0]+7 } else { $after[0] -le $before[0]-5 }
    }
    if ($Cross) {
        $other=@(Get-DragRows (3-$Column))[1]
        $probe.Pointer(0x200,[int]$other[0],$y,1)
        [Threading.Thread]::Sleep(160)
        $held=Get-LastPatchRange
        [Threading.Thread]::Sleep(360)
        if ((Get-LastPatchRange)[0] -ne $held[0]) {throw 'Crossing horizontally kept scrolling the opposite side.'}
        $report.Checks['crossing paused scrolling']=$true
        $probe.Pointer(0x200,$end,$y,1)
        Wait-DiffCheck 'returning to original pane resumed selection' { (Get-LastPatchRange)[0] -ge $held[0]+4 }
    }
    $probe.Pointer(0x202,$end,$y,0)
    Test-DragText $Name $Column $count
    # With four hidden file headers and 180 paired edits, logical row 1
    # is raw old row 5 or raw new row 185. Verify the selection moved with
    # the viewport, not just that the scrollbar advanced.
    $span=$report.Drags[-1]
    if (($Name -eq 'down-right' -and $span.Hi -le $before[1]+183) -or
        ($Name -eq 'up-left-outside' -and $span.Lo -ge $before[0]+4)) {
        throw "The selection did not pass the initial viewport in $Name."
    }
    if (($Name -eq 'down-right' -and ($span.FromByte -ne 3 -or $span.ToByte -ne 7)) -or
        ($Name -eq 'up-left-outside' -and ($span.FromByte -ne 7 -or $span.ToByte -ne 3))) {
        throw "A real painted row was treated as padding in $Name. Got $($span.Source)."
    }
    [Threading.Thread]::Sleep(180)
    $stopped=Get-LastPatchRange
    [Threading.Thread]::Sleep(300)
    if ((Get-LastPatchRange)[0] -ne $stopped[0]) { throw "Still scrolling after mouse-up in $Name." }
    $report.Checks["mouse-up stopped $Name"]=$true
    $report.Controls.Add($Name)
    Save-ImageFrame $Name
}

Wait-DiffEvent 'diff-layout rows='
Wait-DiffCheck 'two source panes ready' {
    $v=Get-DiffLayout
    $v.Contains('diff-cell-16') -and $v.Contains('diff-cell-17') -and $v.Contains('diff-cell-20')
}
Test-DiffThumb 'Split'
foreach ($sample in @(@(94,3),@(105,6),@(120,7))) {
    foreach($side in 1,2) {
        $count=([regex]::Matches((Read-ProbeFile $timing),'diff-drag mode=')).Count+1
        $name="CJK-tab-$side-$($sample[0])"
        $drag=Get-SourceDragSample $name "diff-cell-$($side+15)" "diff-cell-$($side+18)"
        $report.SourceDrags.Add($drag)
        Invoke-SourceDrag $drag.From $drag.To 76 $sample[0] -Snapshot $drag
        Test-DragText $name $side $count $sample[1]
    }
}
Invoke-EdgeDrag 'down-right' 2 $true $false $true
Invoke-EdgeDrag 'up-left-outside' 1 $false $true
Invoke-DiffButton 'diff-wrap'
Wait-DiffEvent 'wrap=true'
Wait-DiffCheck 'wrapped rows hide the horizontal bar' {
    $v=Get-DiffLayout
    $v.Contains('diff-map') -and !$v.Contains('diff-horizontal') -and !$v.Contains('diff-thumb')
}
Invoke-EdgeDrag 'down-left-wrapped' 1 $true $false
Invoke-EdgeDrag 'up-right-wrapped-outside' 2 $false $true
Invoke-DiffButton '单栏'
Wait-DiffEvent 'unified=true wrap=true'
Invoke-EdgeDrag 'unified-down' 0 $true $false
Invoke-EdgeDrag 'unified-up-outside' 0 $false $true

# An input taking focus must stop the active gesture even before mouse-up.
$rows=@(Get-DragRows 0)
$start=$rows[2]
$end=$rows[-1]
$x=[int]($start[0]-$start[2]/2+147)
$y=[int]($end[1]+$end[3]/2-3)
$before=Get-LastPatchRange
$probe.Pointer(0x200,$x,$start[1],0)
$probe.Pointer(0x201,$x,$start[1],1)
[Threading.Thread]::Sleep(85)
$probe.Pointer(0x200,$x,$y,1)
Wait-DiffCheck 'moving before focus transfer' { (Get-LastPatchRange)[0] -ge $before[0]+3 }
$probe.Key(0x72)
Wait-DiffEvent 'diff-find-open'
[Threading.Thread]::Sleep(220)
$held=Get-LastPatchRange
[Threading.Thread]::Sleep(380)
if ((Get-LastPatchRange)[0] -ne $held[0]) { throw 'Auto-scroll continued after focus moved to search.' }
$report.Checks['focus transfer stopped selection before mouse-up']=$true
$probe.Pointer(0x202,$x,$y,0)
$probe.Key(0x1b)
Wait-DiffEvent 'diff-panel-closed'
Invoke-DiffButton 'diff-wrap'
Wait-DiffEvent 'unified=true wrap=false'
Test-DiffThumb 'Unified'
if ((Read-ProbeFile $timing) -match 'diff-drag.*writable=true') {throw 'A reading selection was promoted to a write.'}
$report.Checks['all edge drags stayed read-only']=$true
