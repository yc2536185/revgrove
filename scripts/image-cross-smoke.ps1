# Top-left-aligned crossed images on the private desktop only.
if (!(Get-Variable -Name probe -ErrorAction Ignore) -or !$probe.OwnsWindow()) {
    throw 'Run diff-smoke.ps1 -Case ImageCross.'
}

function Test-ImageCenter([string]$Name,[int[]]$Sides) {
    if (!$CaptureImages) { return }
    Save-ImageFrame $Name
    $v=Get-DiffLayout
    $scale=$probe.PixelScale()
    $bitmap=[Drawing.Bitmap]::new((Join-Path $run "$Name.png"))
    try {
        foreach ($side in $Sides) {
            $bounds=$v["media-canvas-$side"]
            $x=[int][Math]::Round($bounds[0]*$scale)
            $y=[int][Math]::Round($bounds[1]*$scale)
            $count=0
            foreach ($i in -5..5) {
                foreach ($j in -5..5) {
                    if (($bitmap.GetPixel($x+$i,$y+$j).ToArgb() -band 0xffffff) -eq 0x2491d4) { $count++ }
                }
            }
            if ($count -lt 112) { throw "Expected real image pixels at $Name center $side, found $count." }
            $report.Checks["native source pixels visible at $Name center $side"]=$true
        }
    } finally { $bitmap.Dispose() }
}

Wait-DiffEvent 'media-ready'
Wait-DiffEvent 'media-pixels plane=4096x4096 bytes=\d+ changed=516097 total=520192 added=258048 removed=258048 alpha=1'
Invoke-DiffButton 'media-native'
Wait-DiffEvent 'media-native plane=4096x4096 pan=2016,2016'
Test-ImageCenter 'native-both' @(0,1)
Invoke-DiffButton '旧版'
Invoke-DiffButton 'media-native'
Wait-DiffEvent 'media-native plane=4096x64 pan=0,0'
Test-ImageCenter 'native-horizontal' @(0)
Invoke-DiffButton '新版'
Invoke-DiffButton 'media-native'
Wait-DiffEvent 'media-native plane=64x4096 pan=0,0'
Test-ImageCenter 'native-vertical' @(1)
Invoke-DiffButton '像素差异'
Wait-DiffEvent 'media-view Difference'
Invoke-DiffButton 'media-native'
Wait-DiffEvent 'media-native plane=4096x4096 pan=2016,2016' 2
Wait-DiffCheck 'reduction warning persists before hover' {
    $v=Get-DiffLayout
    $v.Contains('media-cell-hint') -and $v.Contains('media-canvas-2')
}
Save-ImageFrame 'reduced-hint'
$center=(Get-DiffLayout)['media-canvas-2']
$found=$false
# The pointer moves in device-independent units. At high DPI several source
# pixels can share a logical DIP. Find one of the eight unchanged neighbours.
foreach ($dy in 0,1,2,-1) {
    foreach ($dx in 0,1,2,-1) {
        $probe.Pointer(0x200,$center[0]+$dx,$center[1]+$dy,0)
        [Threading.Thread]::Sleep(80)
        $lines=[regex]::Matches((Read-ProbeFile $timing),'media-aggregate sample=[^\r\n]+')
        if ($lines.Count -and $lines[-1].Value -match '当前点相同 · 本格 X 32–34  Y 32–34 · 1/9 像素变化') {
            $report.SameInChangedCell=$lines[-1].Value
            $found=$true
            break
        }
    }
    if ($found) {break}
}
if (!$found) {throw 'Failed to distinguish an unchanged pixel from its changed mask cell.'}
Wait-DiffCheck 'hover includes a persistent aggregate message' { (Get-DiffLayout).Contains('media-cell-span') }
Save-ImageFrame 'reduced-unchanged-point'
$probe.Pointer(0x200,$center[0]+70,$center[1],0)
Wait-DiffEvent 'media-aggregate sample=\d+,\d+ 当前点移除'
$probe.Pointer(0x200,$center[0],$center[1]+70,0)
Wait-DiffEvent 'media-aggregate sample=\d+,\d+ 当前点新增'
$probe.Pointer(0x200,$center[0]+70,$center[1]+70,0)
Wait-DiffCheck 'empty union corner does not report false colour data' {
    $v=Get-DiffLayout
    $v.Contains('media-cell-hint') -and !$v.Contains('media-cell-span')
}
Invoke-DiffButton '并排'
Wait-DiffCheck 'leaving reduced view clears its legend' {
    $v=Get-DiffLayout
    $v.Contains('media-canvas-0') -and $v.Contains('media-canvas-1') -and
      !$v.Contains('media-cell-hint') -and !$v.Contains('media-cell-span')
}
