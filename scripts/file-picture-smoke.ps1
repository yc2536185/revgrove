#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$ReadOnly,
    [Alias('CaptureImages')][switch]$Diagnostics,
    [ValidateRange(15,180)][int]$TimeoutSeconds=60
)
# Four actual commits in a private fixture. Neither endpoint of the
# historical comparison is HEAD. The selected image is renamed in between.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
Add-Type -AssemblyName System.Drawing
$report.Suite='FilePicture'
$report.ReadOnly=$ReadOnly.IsPresent
$report.Diagnostics=$Diagnostics.IsPresent
$report.Pixels=[Collections.Generic.List[object]]::new()
$profile=Join-Path $run 'data\session.json'
$oldName='old.png'
$newName='图样.png'
$pair=@('revisions-back','revisions-swap','revision-end-0','revision-end-1')
$noWrite=@('暂存文件','暂存选区','暂存此块','取消暂存文件','取消暂存选区','取消暂存此块',
    'patch-tools','diff-copy-patch','file-stage','file-discard','recovery','batch-files','追溯')
$images=$pair+@('revision-as-bytes','叠加','分割','像素差异')
$raw=$pair+@('revision-as-image','byte-mode-Hex','byte-page-1','byte-search')
$both=$images+@('media-canvas-0','media-canvas-1','blob-oid-0','blob-oid-1')
$single=@('revision-as-bytes','revision-file-active','revisions-back','新版','media-canvas-1','blob-oid-1')
$noImage=@('media-canvas-0','media-canvas-1','media-canvas-2','revision-as-bytes','revision-as-image','byte-mode-Hex','叠加','像素差异')
$noSinglePair=$noWrite+@('revisions-swap','media-canvas-0','media-canvas-2','旧版','叠加','分割','像素差异')
$pictureReady='file-revisions-ready kind=image renamed=true missing-a=false missing-b=false add=0 remove=0'
$rawReady='file-revisions-ready kind=bytes renamed=true missing-a=false missing-b=false add=0 remove=0'
# 40*24 + 28*32 - 28*24 real pixels. Exclude the unoccupied bottom right.
$direct='media-pixels plane=40x32 bytes=12544 changed=1184 total=1184 added=224 removed=288 alpha=0'
$inverse='media-pixels plane=40x32 bytes=12544 changed=1184 total=1184 added=288 removed=224 alpha=0'
# Each site is [canvas, dx, dy, expected RGB, optional second board RGB].
# Offsets are physical pixels relative to the center of the painted canvas.
$directColors=@{Old=@(0,0,0,0xdc143c);New=@(1,0,0,0x4169e1)}
$reverseColors=@{Old=@(0,0,0,0x4169e1);New=@(1,0,0,0xdc143c)}
$currentColors=@{Old=@(0,0,0,0x4169e1);New=@(1,0,0,0x228b22)}
# Both endpoints are opaque at the center. Mix 75% Crimson and 25% RoyalBlue.
$quarterColors=@{Overlap=@(2,0,0,0xb52965)}

function New-HistoryPicture([string]$Name,[int]$Width,[int]$Height,[Drawing.Color]$Fill) {
    $bitmap=[Drawing.Bitmap]::new($Width,$Height,[Drawing.Imaging.PixelFormat]::Format32bppArgb)
    try {
        $g=[Drawing.Graphics]::FromImage($bitmap)
        try { $g.Clear($Fill) } finally { $g.Dispose() }
        $bitmap.Save((Join-Path $repo $Name),[Drawing.Imaging.ImageFormat]::Png)
    } finally { $bitmap.Dispose() }
    $null=Invoke-CheckoutGit @('add','--',$Name)
}
function Save-HistoryPicture([string]$Message) {
    $null=Invoke-CheckoutGit @('-c','user.name=Pictures','-c','user.email=pictures@example.invalid',
        'commit','--no-gpg-sign','-qm',$Message)
    Invoke-CheckoutGit @('rev-parse','HEAD')
}
function Test-PictureOverlay($Frame) {
    # The common plane may have a prepared composite or two live layers.
    return !$Frame.Contains('media-overlay-pending') -and
        ($Frame.Contains('media-overlay-ready') -or
         ($Frame.Contains('media-overlay-old') -and $Frame.Contains('media-overlay-new')))
}
function Wait-PictureFrame([string[]]$With,[string[]]$Without=@()) {
    $state=@{Last=''}
    Wait-CheckoutCondition "stable frame $($With -join ',') / $($report.Clicks.Count)" {
        if (!(Test-Path -LiteralPath $layout)) {return $false}
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if ($With -contains 'media-blend-percent-25' -and !(Test-PictureOverlay $frame)) {
            $state.Last=''
            return $false
        }
        foreach ($key in $Without) {
            if ($frame.Contains($key)) {$state.Last=''; return $false}
        }
        # A partial foreach expression can emit earlier rectangles before
        # returning false. Never let a partially painted frame pass the poll.
        $measured=[Collections.Generic.List[string]]::new()
        foreach ($key in $With) {
            $value=$frame[$key]
            if (!$value -or $value.Count -ne 4 -or $value[2] -le 2 -or $value[3] -le 2) {$state.Last=''; return $false}
            $measured.Add(($value -join ','))
        }
        $now=$measured -join '/'
        if ($now -cne $state.Last) {$state.Last=$now;return $false}
        $state.Frame=$frame
        return $true
    }
    return $state.Frame
}
function Invoke-PictureStep([string]$Button,[string[]]$Expected=@(),[string[]]$With=@(),[string[]]$Without=@()) {
    $frame=Wait-PictureFrame (@($Button)+$With) $Without
    $before=@{}
    foreach ($eventName in $Expected) {$before[$eventName]=Get-CheckoutCount $eventName}
    $box=$frame[$Button]
    $probe.Click($box[0],$box[1],$false)
    $report.Clicks.Add($Button)
    foreach ($eventName in $Expected) {
        Wait-CheckoutCondition "$Button -> $eventName" {
            if ((Get-CheckoutCount 'file-revisions-error')) {throw 'File read failed'}
            (Get-CheckoutCount $eventName) -gt $before[$eventName]
        }
    }
}
function Test-PictureScene([string]$Name,[string[]]$With,[hashtable]$Samples) {
    if (!$Diagnostics) {return}
    $paint=Wait-PictureFrame $With
    # Ask only the instrumented child for its GPUI scene. Do not capture
    # the desktop or use the clipboard, even when the window is occluded.
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-CheckoutCondition "private GPU scene $Name" {!(Test-Path -LiteralPath $flag)}
    $meta=Get-Content -LiteralPath "$run\frame.json" -Raw | ConvertFrom-Json -AsHashtable
    if ($meta.Contains('capture_error')) {throw $meta.capture_error}
    $scale=$probe.PixelScale()
    if ([math]::Abs($scale-$meta.scale) -gt 0.001) {throw "Changed DPI in $Name"}
    $view=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
    foreach ($key in $With) {
        if (($paint[$key] -join ',') -cne ($view[$key] -join ',')) {throw "Stale $key in $Name"}
    }
    if ($With -contains 'media-blend-percent-25' -and !(Test-PictureOverlay $view)) {
        throw "The overlay was replaced during $Name"
    }
    $file=Join-Path $run "$Name.png"
    Copy-Item -LiteralPath "$run\scene.png" -Destination $file
    $view | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath "$run\$Name.layout.json" -Encoding utf8NoBOM
    $bitmap=[Drawing.Bitmap]::new($file)
    try {
        if ([math]::Abs($bitmap.Width-$meta.width*$scale) -gt 1 -or
            [math]::Abs($bitmap.Height-$meta.height*$scale) -gt 1) {throw "Changed window dimensions in $Name"}
        foreach ($site in $Samples.Keys) {
            $samplePoint=$Samples[$site]
            $box=$view["media-canvas-$($samplePoint[0])"]
            if (!$box -or [math]::Abs($samplePoint[1])+2 -ge $box[2]*$scale/2 -or
                [math]::Abs($samplePoint[2])+2 -ge $box[3]*$scale/2) {throw "Clipped $site in $Name"}
            $x=[int][math]::Round($box[0]*$scale)+$samplePoint[1]
            $y=[int][math]::Round($box[1]*$scale)+$samplePoint[2]
            $actual=$bitmap.GetPixel($x,$y).ToArgb() -band 0xffffff
            $errorMax=255
            foreach ($expected in $samplePoint[3..($samplePoint.Count-1)]) {
                $delta=0
                foreach ($shift in 16,8,0) {
                    $value=($actual -shr $shift) -band 255
                    $wanted=($expected -shr $shift) -band 255
                    $delta=[math]::Max($delta,[math]::Abs($value-$wanted))
                }
                $errorMax=[math]::Min($errorMax,$delta)
            }
            $report.Pixels.Add(@{Frame=$Name;Site=$site;X=$x;Y=$y;RGB=$actual;MaxError=$errorMax})
            if ($errorMax -gt 2) {throw "Wrong $site color in $Name (RGB $actual, max channel error $errorMax)"}
        }
    } finally { $bitmap.Dispose() }
}

function Get-PictureCheckoutProof {
    $index=Invoke-CheckoutGit @('-C',$linked,'rev-parse','--path-format=absolute','--git-path','index')
    [ordered]@{
        References=Invoke-CheckoutGit @('show-ref')
        Trees=Invoke-CheckoutGit @('worktree','list','--porcelain')
        Primary=Invoke-CheckoutGit @('rev-parse','HEAD')
        Linked=Invoke-CheckoutGit @('-C',$linked,'rev-parse','HEAD')
        PrimaryIndex=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        LinkedIndex=(Get-FileHash -LiteralPath $index).Hash
        PrimaryFile=(Get-FileHash -LiteralPath (Join-Path $repo $newName)).Hash
        LinkedFile=(Get-FileHash -LiteralPath (Join-Path $linked $newName)).Hash
    } | ConvertTo-Json -Compress
}
try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    New-HistoryPicture $oldName 40 24 ([Drawing.Color]::Crimson)
    $first=Save-HistoryPicture 'first picture'
    $firstBytes=(Get-Item -LiteralPath (Join-Path $repo $oldName)).Length
    $null=Invoke-CheckoutGit @('mv','--',$oldName,$newName)
    $rename=Save-HistoryPicture 'rename only'
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse',"${rename}:$newName")) (Invoke-CheckoutGit @('rev-parse',"${first}:$oldName")) 'rename retained the original blob'
    New-HistoryPicture $newName 28 32 ([Drawing.Color]::RoyalBlue)
    $second=Save-HistoryPicture 'cross shapes'
    $secondBytes=(Get-Item -LiteralPath (Join-Path $repo $newName)).Length
    New-HistoryPicture $newName 30 16 ([Drawing.Color]::ForestGreen)
    $head=Save-HistoryPicture 'a different working file'
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','side','--',$linked,'HEAD')
    $report.Endpoints=@($first,$second)
    $walk=Invoke-CheckoutGit @('log','--format=%H','--follow','--',$newName)
    Test-CheckoutValue (($walk -split '\r?\n') -join ',') (@($head,$second,$rename,$first) -join ',') 'verified rename order'
    $proof=Get-PictureCheckoutProof
    $space=@{name='图片';tabs=@($repo,$linked);selected=0}
    @{schema=2;library=@{current=0;spaces=@($space)}} |ConvertTo-Json -Depth 8 |Set-Content -LiteralPath $profile -Encoding utf8NoBOM
    $beforeProfile=(Get-FileHash -LiteralPath $profile).Hash
    $app=New-CheckoutProcess $exe
    $app.Environment['REVGROVE_TIMINGS']=$events
    $app.Environment['REVGROVE_UI_LAYOUT']=$layout
    $app.Environment['REVGROVE_DATA_DIR']="$run\data"
    if ($Diagnostics) {$app.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run}
    $probe.Start($app,'',$ReadOnly.IsPresent)
    Wait-CheckoutCondition 'latest image on main checkout' {
        (Get-CheckoutCount 'media-ready') -and $probe.Title.Contains('中文 仓库') -and (Get-CheckoutRegion 'tab-1')
    }
    $probe.Resize([int](1460*$probe.PixelScale()),[int](970*$probe.PixelScale()))
    Invoke-PictureStep '文件历史' 'inspect-ready rows=4 blame=false' -With '像素差异','tab-1' -Without '追溯'
    Invoke-PictureStep 'history-compare-3' 'file-revisions-pin' -With 'history-compare-1'
    # Same blob before and after the rename must produce a notice, not a
    # second image plane or any left-over image/byte mode selectors.
    $same='file-revisions-ready kind=identical renamed=true missing-a=false missing-b=false add=0 remove=0'
    Invoke-PictureStep 'history-compare-2' @('file-revisions-open',$same) -With 'history-unpin'
    Invoke-PictureStep 'revisions-back' 'file-revisions-back' -With ($pair+'revisions-rename') -Without ($noWrite+$noImage)
    Invoke-PictureStep 'history-read-2' "file-single-ready mode=File kind=image renamed=true size=$firstBytes add=0 remove=0" -With 'history-unpin'
    Test-PictureScene 'renamed-snapshot' $single @{New=@(1,0,0,0xdc143c)}
    Invoke-PictureStep 'revision-change' "file-single-ready mode=Change kind=identical renamed=true size=$firstBytes add=0 remove=0" -With $single -Without $noSinglePair
    Invoke-PictureStep 'revisions-back' 'file-revisions-back' -With 'revision-change-active','revisions-rename' -Without ($noWrite+$noImage+'revisions-swap')
    $report.Checks.Add('Compared the rename both as A/B and as a single first-parent change')
    Invoke-PictureStep 'history-compare-1' @('file-revisions-open',$direct,$pictureReady) -With 'history-unpin'
    Test-PictureScene 'historical-direct' $both $directColors
    $frame=Wait-PictureFrame ($both+'file-0') $noWrite
    $box=$frame['file-0']
    $probe.Click($box[0],$box[1],$true)
    $report.Clicks.Add('right=file-0')
    $null=Wait-PictureFrame ($both+'file-history') ($noWrite+@('file-blame','file-patch','file-external-diff'))
    $probe.Key(27)
    Invoke-PictureStep '叠加' 'media-view Overlay' -With $both -Without ($noWrite+'file-history')
    Invoke-PictureStep 'opacity-25' -With 'media-blend'
    $overlay=$images+@('media-canvas-2','media-blend-percent-25')
    Test-PictureScene 'quarter-before' $overlay $quarterColors
    Invoke-PictureStep 'tab-1' 'media-released bytes=12544','media-ready' -With $overlay -Without $noWrite
    Wait-CheckoutCondition 'linked checkout uses current image pair' {
        $probe.Title.Contains('linked') -and (Get-CheckoutRegion '文件历史') -and !(Get-CheckoutRegion 'revisions-back')
    }
    Test-PictureScene 'linked-current' @('文件历史','media-canvas-0','media-canvas-1') $currentColors
    Invoke-PictureStep 'tab-0' @('file-revisions-image-resumed',$direct,$pictureReady)
    Test-PictureScene 'quarter-after' $overlay $quarterColors
    Invoke-PictureStep '分割' 'media-view Split' -With $overlay -Without $noWrite
    Invoke-PictureStep '像素差异' 'media-view Difference' -With 'media-divider'
    if ($Diagnostics) {
        # The top-left aligned 40x32 union has a 28x24 overlap and two
        # unequal arms. In native mode this pair has zero camera offset.
        Invoke-PictureStep 'media-native' 'media-native plane=40x32 pan=0,0' -With 'media-canvas-2','media-legend'
        Test-PictureScene 'difference-native' @('media-canvas-2','media-legend','revision-as-bytes') @{
            Modified=@(2,-6,-4,0xf7a137)
            Added=@(2,-6,12,0x2ebb7f)
            Removed=@(2,14,-4,0xde4f63)
            Empty=@(2,14,12,0x222933,0x303946)
        }
    }
    Invoke-PictureStep 'revision-as-bytes' @('file-revisions-bytes',$rawReady) -With ($images+'media-legend') -Without $noWrite
    Invoke-PictureStep 'revisions-swap' @('file-revisions-swap',$rawReady) -With $raw -Without ($noWrite+@('叠加','media-canvas-0','media-canvas-1','media-canvas-2'))
    Invoke-PictureStep 'revision-as-image' @('file-revisions-image',$inverse,$pictureReady) -With $raw -Without $noWrite
    Test-PictureScene 'historical-inverted' $both $reverseColors
    Invoke-PictureStep 'revisions-back' 'file-revisions-back' -With $both -Without $noWrite

    # Single-file reads use the historical blob, independently of HEAD.
    Invoke-PictureStep 'history-read-1' "file-single-ready mode=File kind=image renamed=false size=$secondBytes add=0 remove=0" -With 'history-unpin'
    Test-PictureScene 'second-snapshot' $single @{New=@(1,0,0,0x4169e1)}
    Invoke-PictureStep 'revision-change' @($direct,"file-single-ready mode=Change kind=image renamed=false size=$secondBytes add=0 remove=0") -With $single -Without $noSinglePair
    Invoke-PictureStep 'revisions-back' 'file-revisions-back' -With 'revision-change-active','像素差异' -Without $noWrite
    Invoke-PictureStep 'history-read-3' "file-single-ready mode=File kind=image renamed=false size=$firstBytes add=0 remove=0" -With 'history-unpin'
    Invoke-PictureStep 'revision-as-bytes' "file-single-ready mode=File kind=bytes renamed=false size=$firstBytes add=0 remove=0" -With $single
    Invoke-PictureStep 'revisions-back' 'file-revisions-back' -With 'revision-file-active','byte-mode-Hex' -Without $noWrite
    Invoke-PictureStep '文件历史' 'media-ready' -With 'history-unpin'
    $null=Wait-PictureFrame @('文件历史','像素差异') @('revisions-back','revision-as-image','追溯')
    Test-CheckoutValue (Get-CheckoutCount 'file-revisions-error') 0 'all historical reads completed'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no Git writes'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') 0 'no attempted writes'
    if ($Diagnostics) {Test-CheckoutValue $report.Pixels.Count 14 'eight private scenes supplied fourteen matching pixel sites'}
    Test-CheckoutValue (Get-PictureCheckoutProof) $proof 'both original images, indexes, branches and registrations unchanged'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Unexpected historical image exit'}
try {
    if ($ReadOnly) { Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $beforeProfile 'read-only profile unchanged' }
    Test-CheckoutValue (Get-PictureCheckoutProof) $proof 'clean exit did not change the fixtures'
} catch {
    $report.Passed=$false
    $report.Failure=$_.Exception.Message
    throw
} finally {
    $report|ConvertTo-Json -Depth 5|Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
Write-Host "PASS FilePicture read-only=$($ReadOnly.IsPresent) $($report.Checks.Count) checks, $($report.Clicks.Count) controls"
