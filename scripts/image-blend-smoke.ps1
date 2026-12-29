#Requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RustExe,
    [switch]$Diagnostics,
    [switch]$Large,
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)
# Only the temporary repository and private desktop. The standard release
# exposes painted layer geometry. -Diagnostics adds real GPU pixel readback.
if ($Large -and !$Diagnostics) {throw 'Use -Large -Diagnostics with an instrumented executable.'}
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
Add-Type -AssemblyName System.Drawing
$report.Suite='ImageBlend'
$report.Diagnostics=[bool]$Diagnostics
$report.Pixels=[Collections.Generic.List[object]]::new()
$report.Mismatches=[Collections.Generic.List[string]]::new()
$file=Join-Path $repo '透明区域.png'
# Coordinates in the top-left-aligned source plane. The first four points
# retain the original hole, opaque overlap and two old-only margins.
$points=[ordered]@{
    NewHole=@(16,16); Overlap=@(80,40); RightEdge=@(220,50); LowerEdge=@(100,150)
    Same=@(172,80); Partial=@(84,108); OldHole=@(52,92); BothHoles=@(156,36)
}
$origin=@(120,80)
if ($Large) {
    $report.Suite='ImageBlendLarge'
    $report.Frames=[Collections.Generic.List[object]]::new()
    $report.PendingSeen=[Collections.Generic.List[int]]::new()
    $origin=@(900,600)
    foreach ($key in $points.Keys) {
        $points[$key][0]+=780
        $points[$key][1]+=520
    }
    $points['OuterAlpha']=@(744,600)
    $camera=@{Dark=1; After=0; Ticket=0; Geometry=''}
}
function Write-BlendFixture([int]$Width,[int]$Height,[Drawing.Color]$Color,[bool]$Hole) {
    $bmp=if ($Large) {[Drawing.Bitmap]::new(1800,1200)} else {[Drawing.Bitmap]::new($Width,$Height)}
    $g=[Drawing.Graphics]::FromImage($bmp)
    try {
        if (!$Large) {$g.Clear($Color)}
        $g.CompositingMode=[Drawing.Drawing2D.CompositingMode]::SourceCopy
        if ($Large) {
            # Two full-size translucent sources. Keep the small reference
            # pattern in the centre of the cropped, unscaled viewport.
            $alpha=if ($Hole) {120} else {164}
            $g.Clear([Drawing.Color]::FromArgb($alpha,$Color))
            $g.TranslateTransform(780,520)
            $g.FillRectangle([Drawing.Brushes]::Transparent,0,0,240,160)
            $solid=[Drawing.SolidBrush]::new($Color)
            try {$g.FillRectangle($solid,0,0,$Width,$Height)} finally {$solid.Dispose()}
        }
        if($Hole) {
            $g.FillRectangle([Drawing.Brushes]::Transparent,0,0,52,52)
        } else {
            $g.FillRectangle([Drawing.Brushes]::Transparent,42,82,20,20)
        }
        $g.FillRectangle([Drawing.Brushes]::Transparent,146,26,20,20)
        # A compact opaque landmark moves 13 device pixels at 125% zoom.
        $g.FillRectangle([Drawing.Brushes]::LimeGreen,166,74,12,12)
        $partial=if ($Hole) {[Drawing.Color]::FromArgb(176,24,72,232)} else {[Drawing.Color]::FromArgb(96,244,196,36)}
        $brush=[Drawing.SolidBrush]::new($partial)
        try {$g.FillRectangle($brush,74,98,20,20)} finally {$brush.Dispose()}
        $bmp.Save($file,[Drawing.Imaging.ImageFormat]::Png)
    } finally { $g.Dispose(); $bmp.Dispose() }
}
function Test-BlendFrame($View,[int]$Value) {
    if ($Large -and $View.Contains('media-overlay-pending')) {
        $pending=$View['media-overlay-async']
        if ($pending -and !$report.PendingSeen.Contains($pending[0])) {$report.PendingSeen.Add($pending[0])}
    }
    if (!$View.Contains('media-canvas-2') -or !$View.Contains("media-blend-percent-$Value") -or
        $View.Contains('media-overlay-pending')) {return $false}
    $oldLayer=$View.Contains('media-overlay-old')
    $newLayer=$View.Contains('media-overlay-new')
    $ready=$View.Contains('media-overlay-ready')
    if ($Value -eq 0) {return $oldLayer -and !$newLayer -and !$ready}
    if ($Value -eq 100) {return $newLayer -and !$oldLayer -and !$ready}
    # Also accept the original two-layer renderer to measure it with the
    # same pixel oracle. Never read a pending composite or a bare slider.
    return $ready -or ($oldLayer -and $newLayer)
}
function Wait-BlendValue([int]$Value) {
    Wait-CheckoutCondition "painted $Value percent with correct underlying layers" {
        $view=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        Test-BlendFrame $view $Value
    }
}
function Move-BlendTrack([double]$Ratio) {
    $box=Get-CheckoutRegion 'media-blend'
    $x=[int][math]::Round($box[0]+($Ratio-0.5)*$box[2])
    $y=$box[1]
    $probe.Pointer(0x200,$box[0],$y,0)
    $probe.Pointer(0x201,$box[0],$y,1)
    $probe.Pointer(0x200,$x,$y,1)
    $probe.Pointer(0x202,$x,$y,0)
    $report.Clicks.Add("media-blend drag $Ratio")
}
function Invoke-BlendDrag {
    Move-BlendTrack 0.37
    Wait-CheckoutCondition 'drag reaches a non-preset value' {
        $view=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        foreach ($n in 36,37,38) {
            if (Test-BlendFrame $view $n) { $report.DragPercent=$n; return $true }
        }
        return $false
    }
}
function Get-LargePaint($View,[int]$Value) {
    # Everything, including the job identity, must come from one painted
    # layout. A fast job can finish before the first poll of its pending flag.
    $job=$View['media-overlay-async']
    if (!(Test-BlendFrame $View $Value)) {return}
    $size=$probe.ClientSizeDips()
    $scale=$probe.PixelScale()
    $right=$View['preferences']
    $bottom=$View['activity-open']
    $area=$View['media-canvas-2']
    if (!$right -or !$bottom) {return}
    $dx=$size[0]-$right[0]-$right[2]/2
    $dy=$size[1]-$bottom[1]-$bottom[3]/2
    if ($dx -lt -1 -or $dx -gt 32 -or $dy -lt -1 -or $dy -gt 16) {return}
    if ($Value -in 0,100) {
        if ($job) {return}
        $job=@(0,$camera.Dark,0,0)
    } else {
        if (!$job -or $job.Count -ne 4 -or $job[0] -le $camera.After -or $job[1] -ne $camera.Dark -or
            !$View.Contains('media-overlay-ready') -or !$View.Contains('media-overlay-old') -or
            !$View.Contains('media-overlay-new') -or $job[2]*$job[3] -le 128*1024) {return}
        # The source fills the smaller of the image and the 1:1 viewport.
        # Layout bounds are rounded to DIPs before the probe serializes them.
        foreach ($axis in 0,1) {
            $extent=[math]::Min([double]($origin[$axis]*2),$area[$axis+2]*$scale)
            if ([math]::Abs($extent-$job[$axis+2]) -gt (1+$scale)) {return}
        }
        foreach ($i in 0..3) {
            if ([math]::Abs($View['media-overlay-ready'][$i]-$area[$i]) -gt 1) {return}
        }
    }
    return [ordered]@{
        Ticket=$job[0]; Dark=$job[1]; Output=@($job[2],$job[3]); Canvas=$area
        Client=$size; Scale=$scale; Percent=$Value; Geometry=(@($size)+@($area)+@($scale)) -join ','
    }
}
function Wait-LargePaint([int]$Value) {
    $state=@{}
    Wait-CheckoutCondition "stable viewport for $Value percent, dark=$($camera.Dark), after=$($camera.After)" {
        $view=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $paint=Get-LargePaint $view $Value
        if (!$paint) {return $false}
        $state.Paint=$paint
        return $true
    }
    $paint=$state.Paint
    if ($camera.Geometry -and $camera.Geometry -cne $paint.Geometry) {throw 'The camera moved between reference and sample'}
    if ($camera.Ticket -and $paint.Ticket -and $camera.Ticket -ne $paint.Ticket) {
        throw "Changing the slider rebuilt the composite, ticket $($camera.Ticket) became $($paint.Ticket)"
    }
    $camera.Geometry=$paint.Geometry
    $camera.Ticket=$paint.Ticket
    return $paint
}
function Get-BlendSamples([string]$Name,[int]$Value,[double]$Zoom=1) {
    if ($Large) {$before=Wait-LargePaint $Value}
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-CheckoutCondition "GPU captured $Name" { !(Test-Path -LiteralPath $flag) }
    $frame=Get-Content "$run\frame.json" -Raw|ConvertFrom-Json -AsHashtable
    if($frame.Contains('capture_error')){throw $frame.capture_error}
    Copy-Item -LiteralPath "$run\scene.png" -Destination "$run\$Name.png"
    Copy-Item -LiteralPath $layout -Destination "$run\$Name.layout.json"
    $view=Get-Content -LiteralPath "$run\$Name.layout.json" -Raw | ConvertFrom-Json -AsHashtable
    if (!(Test-BlendFrame $view $Value)) {throw "Stale layout at $Name"}
    $center=$view['media-canvas-2']
    $scale=$probe.PixelScale()
    if ([Math]::Abs($scale-$frame.scale) -gt 0.001) {throw "DPI changed during $Name"}
    $cx=[int][Math]::Round($center[0]*$scale)
    $cy=[int][Math]::Round($center[1]*$scale)
    $samples=[ordered]@{}
    $bmp=[Drawing.Bitmap]::new("$run\$Name.png")
    try {
        if ($Large) {
            $after=Get-LargePaint $view $Value
            if (!$after -or $after.Geometry -cne $before.Geometry -or $after.Ticket -ne $before.Ticket -or
                ($after.Output -join ',') -cne ($before.Output -join ',') -or
                [math]::Abs($after.Client[0]-$frame.width) -gt 1 -or [math]::Abs($after.Client[1]-$frame.height) -gt 1 -or
                [math]::Abs($bmp.Width-$frame.width*$scale) -gt 1 -or [math]::Abs($bmp.Height-$frame.height*$scale) -gt 1) {
                throw "Painted size or asynchronous job changed during GPU readback of $Name"
            }
            $after.Name=$Name
            $after.Bitmap=@($bmp.Width,$bmp.Height)
            $report.Frames.Add($after)
        }
        foreach ($site in $points.Keys) {
            # Restrict the one extra zoomed capture to opaque landmarks.
            # Their endpoints do not depend on the checker tile underneath.
            if ($Zoom -ne 1 -and $site -notin 'Overlap','Same') {continue}
            $point=$points[$site]
            $dx=[int][Math]::Round(($point[0]-$origin[0])*$Zoom)
            $dy=[int][Math]::Round(($point[1]-$origin[1])*$Zoom)
            if ([math]::Abs($dx)+1 -ge $center[2]*$scale/2 -or [math]::Abs($dy)+1 -ge $center[3]*$scale/2) {
                throw "Sample $site is clipped in $Name"
            }
            $samples[$site]=$bmp.GetPixel(($cx+$dx),($cy+$dy)).ToArgb() -band 0xffffff
        }
        return $samples
    } finally { $bmp.Dispose() }
}
function Test-BlendEndpoints($Old,$New,[string]$Background) {
    $board=if ($Background -eq 'dark') {0x222933,0x303946} else {0xe1e4e8,0xffffff}
    foreach ($site in 'NewHole','Overlap','RightEdge','LowerEdge') {
        if ($Old[$site] -ne 0xd53a42) {throw "Unexpected old pixel $site on $Background"}
    }
    if ($New.Overlap -ne 0x2768d7 -or $New.OldHole -ne 0x2768d7) {throw "Unexpected new pixels on $Background"}
    foreach ($site in 'NewHole','RightEdge','LowerEdge','BothHoles') {
        if ($New[$site] -notin $board) {throw "Unexpected new checker at $site on $Background"}
    }
    if ($Old.OldHole -notin $board -or $Old.BothHoles -ne $New.BothHoles) {throw "Unexpected old checker on $Background"}
    if ($Old.Same -ne 0x32cd32 -or $New.Same -ne $Old.Same) {throw "Opaque landmark missing on $Background"}
    if ($Old.Partial -eq $New.Partial -or $Old.Partial -in $board -or $New.Partial -in $board) {
        throw "Missing translucent endpoint on $Background"
    }
    $report.Checks.Add("$Background pure old/new colors, checkerboard holes, both margins and opaque landmark")
}
function Get-BlendRgb([int]$Pixel) {
    foreach ($shift in 16,8,0) {($Pixel -shr $shift) -band 255}
}
function Compare-BlendPixels([string]$Name,[int]$Value,$Old,$New,$Pixels,[int]$Tolerance=2) {
    # Interpolate measured endpoints on this background, not PNG channels
    # or an assumed checker color. Allow the two 8-bit rounding steps.
    $max=0
    foreach ($site in $Pixels.Keys) {
        $a=@(Get-BlendRgb $Old[$site])
        $b=@(Get-BlendRgb $New[$site])
        $actual=@(Get-BlendRgb $Pixels[$site])
        $expected=[int[]]::new(3)
        $delta=0
        foreach ($i in 0..2) {
            $weighted=($a[$i]*(100-$Value)+$b[$i]*$Value)/100
            $expected[$i]=[math]::Round([double]$weighted,[MidpointRounding]::AwayFromZero)
            $delta=[math]::Max($delta,[math]::Abs($actual[$i]-$expected[$i]))
        }
        $max=[math]::Max($max,$delta)
        $report.Pixels.Add([ordered]@{
            Frame=$Name; Percent=$Value; Site=$site; Source=$points[$site]
            Old=$a; New=$b; Expected=$expected; Actual=$actual; MaxError=$delta; Tolerance=$Tolerance
        })
        if ($delta -gt $Tolerance) {
            $report.Mismatches.Add("$Name $site ($($points[$site] -join ',')) expected $expected, got $actual, max error $delta")
        }
    }
    if ($max -le $Tolerance) { $report.Checks.Add("$Name $($Pixels.Count) GPU samples, max channel error $max") }
}
function Invoke-LargeBackgroundBurst {
    $camera.After=$camera.Ticket
    $camera.Ticket=0
    $camera.Dark=0
    $button=Get-CheckoutRegion 'media-bg'
    # No per-click settle wait. The final light frame must be newer than
    # the dark drag, and the trace must confirm that all three clicks landed.
    foreach ($i in 1..3) {$probe.Click($button[0],$button[1],$false)}
    $report.Clicks.Add('media-bg x3 without waiting')
    Wait-CheckoutCondition 'light, dark and light toggles delivered' {
        (Get-CheckoutCount 'media-dark false') -eq 2 -and (Get-CheckoutCount 'media-dark true') -eq 1
    }
    Get-BlendSamples 'light-burst' $report.DragPercent
}
function Test-LargeResize {
    $before=$report.Frames[$report.Frames.Count-1]
    $camera.After=$before.Ticket
    $camera.Ticket=0
    $camera.Geometry=''
    foreach ($size in @(@(1110,820),@(1440,1020),@(1250,880))) {
        $probe.Resize($size[0],$size[1])
    }
    $report.Clicks.Add('rapid resize 1110x820, 1440x1020, 1250x880')
    $resized=Get-BlendSamples 'resize-burst' $report.DragPercent
    $after=$report.Frames[$report.Frames.Count-1]
    if ($before.Geometry -ceq $after.Geometry -or ($before.Output -join ',') -ceq ($after.Output -join ',')) {
        throw 'Rapid resize did not produce a new viewport and cropped texture size'
    }
    # A late worker must not replace the first accepted frame. Do not touch
    # the mouse or slider between the two GPU reads.
    $stable=Get-BlendSamples 'resize-settled' $report.DragPercent
    # Measure both endpoints *after* the burst, on the new checker phase.
    Invoke-CheckoutClick 'opacity-0'
    $a=Get-BlendSamples 'resize-old' 0
    Invoke-CheckoutClick 'opacity-100'
    $b=Get-BlendSamples 'resize-new' 100
    Test-BlendEndpoints $a $b 'light'
    Compare-BlendPixels 'resize-burst' $report.DragPercent $a $b $resized 3
    Compare-BlendPixels 'resize-settled' $report.DragPercent $a $b $stable 3
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Overlay fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','image@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    Write-BlendFixture 240 160 ([Drawing.Color]::FromArgb(213,58,66)) $false
    $null=Invoke-CheckoutGit @('add','--','透明区域.png')
    $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m','old')
    Write-BlendFixture 200 140 ([Drawing.Color]::FromArgb(39,104,215)) $true
    $null=Invoke-CheckoutGit @('add','--','透明区域.png')
    $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m','new')
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    if ($Diagnostics) { $start.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run }
    if ($Large) {
        @{schema=2;split=146} | ConvertTo-Json | Set-Content -LiteralPath "$run\data\session.json" -Encoding utf8NoBOM
        $sessionHash=(Get-FileHash -LiteralPath "$run\data\session.json").Hash
    }
    $probe.Start($start,$repo,$true)
    if ($Large) {
        Wait-CheckoutCondition 'private large image window' {$probe.OwnsWindow() -and (Get-CheckoutRegion '叠加')}
        $probe.Resize(1470,1000)
    }
    Invoke-CheckoutClick '叠加'
    Wait-BlendValue 50
    if ($Large) {Invoke-CheckoutStep 'media-native' 'media-native plane=1800x1200 pan=0,0'}
    else {Invoke-CheckoutStep 'media-native' 'media-native plane=240x160 pan=0,0'}
    foreach ($background in 'dark','light') {
        $prefix=''
        if ($background -eq 'light') {
            if (!$Diagnostics) {break}
            if ($Large) {$lightBurst=Invoke-LargeBackgroundBurst}
            else {Invoke-CheckoutStep 'media-bg' 'media-dark false'}
            $prefix='light-'
        }
        Invoke-CheckoutClick 'opacity-0'
        Wait-BlendValue 0
        if ($Diagnostics) {$old=Get-BlendSamples "${prefix}pure-old" 0}
        Invoke-CheckoutClick 'opacity-100'
        Wait-BlendValue 100
        if ($Diagnostics) {
            $new=Get-BlendSamples "${prefix}pure-new" 100
            Test-BlendEndpoints $old $new $background
            if ($background -eq 'dark') {
                $darkOld=$old
                $darkNew=$new
            } elseif ($old.Partial -eq $darkOld.Partial -or $new.Partial -eq $darkNew.Partial) {
                throw 'Both partial-alpha endpoints must react to the background change'
            } elseif ($Large) {
                if ($old.OuterAlpha -eq $darkOld.OuterAlpha -or $new.OuterAlpha -eq $darkNew.OuterAlpha) {
                    throw 'The full-sized translucent sources did not respond to the background'
                }
                Compare-BlendPixels 'light-burst' $report.DragPercent $old $new $lightBurst 3
            }
        }
        foreach ($preset in 25,50,75) {
            Invoke-CheckoutClick "opacity-$preset"
            Wait-BlendValue $preset
            if ($Diagnostics) {
                $name="$background-$preset"
                $pixels=Get-BlendSamples $name $preset
                Compare-BlendPixels $name $preset $old $new $pixels
            }
        }
        if ($Large) {
            Invoke-BlendDrag
            $blend=Get-BlendSamples "$background-drag" $report.DragPercent
            Compare-BlendPixels "$background-drag" $report.DragPercent $old $new $blend 3
            $report.Checks.Add("$background async ticket $($camera.Ticket) reused at 25, 50, 75 and drag $($report.DragPercent)")
        }
    }
    if ($Large) {Test-LargeResize}
    elseif ($Diagnostics) {
        Invoke-CheckoutStep 'media-in' 'media-zoom 125%'
        Wait-BlendValue 75
        $zoomed=Get-BlendSamples 'light-75-zoom' 75 1.25
        Compare-BlendPixels 'light-75-zoom' 75 $old $new $zoomed
        Invoke-CheckoutStep 'media-native' 'media-native plane=240x160 pan=0,0'
        Invoke-CheckoutStep 'media-bg' 'media-dark true'
    }
    if (!$Large) {Invoke-BlendDrag}
    if ($Diagnostics -and !$Large) {
        $blended=Get-BlendSamples 'intermediate' $report.DragPercent
        if ($blended.Overlap -in $darkOld.Overlap,$darkNew.Overlap -or $blended.NewHole -in $darkOld.NewHole,$darkNew.NewHole) {
            throw 'Drag produced an endpoint instead of a blend.'
        }
        $report.Checks.Add('intermediate frame differs from both endpoints')
        # The drag indicator additionally rounds its continuous value to 1%.
        Compare-BlendPixels 'intermediate' $report.DragPercent $darkOld $darkNew $blended 3
    }
    Move-BlendTrack -0.02
    Wait-BlendValue 0
    Move-BlendTrack 1.02
    Wait-BlendValue 100
    Invoke-CheckoutClick '分割'
    Wait-CheckoutCondition 'split handle replaces overlay' { (Get-CheckoutRegion 'media-divider') -and !(Get-CheckoutRegion 'media-blend') }
    Invoke-CheckoutClick '叠加'
    Wait-BlendValue 100
    $probe.Resize(960,740)
    [Threading.Thread]::Sleep(220)
    Wait-CheckoutCondition 'narrow layout retains slider endpoints and presets' {
        (Get-CheckoutRegion 'opacity-0') -and (Get-CheckoutRegion 'media-blend') -and
            (Get-CheckoutRegion 'opacity-100') -and (Get-CheckoutRegion 'opacity-75')
    }
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain=v1')) '' 'worktree remains clean'
    if ($Large) {
        Test-CheckoutValue $report.Pixels.Count '99' 'two backgrounds, continuous drag, rapid contrast and resized samples'
        Test-CheckoutValue $report.Frames.Count '17' 'all six references and eleven blended frames recorded'
        Test-CheckoutValue (Get-FileHash -LiteralPath "$run\data\session.json").Hash $sessionHash 'read-only profile unchanged'
    } elseif ($Diagnostics) {
        Test-CheckoutValue $report.Pixels.Count '58' '48 preset, 2 zoom and 8 continuous drag samples'
    }
    # Keep all intermediate frames for the comparison with the previous build.
    if ($report.Mismatches.Count) {throw "$($report.Mismatches.Count) GPU color mismatches. First: $($report.Mismatches[0])"}
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) { throw 'Image blend window did not close cleanly' }
Write-Host "PASS $($report.Suite) $($report.Checks.Count) checks, $($report.Clicks.Count) controls."
