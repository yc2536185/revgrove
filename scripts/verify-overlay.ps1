#Requires -Version 7.2
# Read a completed -Large -Diagnostics run. Compare every interior pixel
# against the corresponding endpoint captures of the same geometry.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Folder)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
public static class SgVisibleBlendPixels {
 public static int[] Summary(byte[] a,byte[] b,byte[] blend,int t,int tol) {
  if(a.Length!=b.Length || a.Length!=blend.Length || a.Length%4!=0) throw new System.Exception("Geometry mismatch");
  int[] result=new int[6];
  for(int p=0;p<a.Length;p+=4) {
   int peak=0;
   for(int k=0;k<3;k++) {
     int expected=((100-t)*a[p+k]+t*b[p+k]+50)/100;
     int err=System.Math.Abs(expected-blend[p+k]);
     if(err>peak)peak=err;
   }
   if(peak>result[0])result[0]=peak;
   if(peak>tol)result[1]++;
   result[2+System.Math.Min(peak,3)]++;
  }
  return result;
 }
}
'@
$folderPath=(Resolve-Path -LiteralPath $Folder).ProviderPath
$f=Get-Content -LiteralPath "$folderPath\results.json" -Raw|ConvertFrom-Json -AsHashtable
if(!$f.Passed -or $f.Forced -or $f.ExitCode -ne 0 -or $f.Suite -cne 'ImageBlendLarge' -or
    $f.Pixels.Count -ne 99 -or $f.Frames.Count -ne 17 -or $f.Mismatches.Count -ne 0 -or
    (Get-FileHash -LiteralPath "$folderPath\revgrove.exe").Hash -cne $f.SHA256) {
    throw 'Expected a successful large overlay sample and its program.'
}
$expected=@{
    'pure-old'=0; 'pure-new'=100; 'light-pure-old'=0; 'light-pure-new'=100
    'resize-old'=0; 'resize-new'=100; 'dark-25'=25; 'dark-50'=50; 'dark-75'=75
    'light-25'=25; 'light-50'=50; 'light-75'=75
}
foreach($name in 'dark-drag','light-drag','light-burst','resize-burst','resize-settled'){
    $expected[$name]=$f.DragPercent
}
if ($f.DragPercent -notin 36,37,38) {throw 'Unexpected non-preset percentage'}
$measured=@{}
foreach($entry in $f.Frames){
    if (!$expected.ContainsKey($entry.Name) -or $entry.Percent -ne $expected[$entry.Name] -or $measured.ContainsKey($entry.Name)) {
        throw 'Invalid frame or blend weight.'
    }
    $measured[$entry.Name]=$entry
}
function Read-FramePixels([string]$Name,$Frame){
    $bmp=[Drawing.Bitmap]::new((Join-Path $folderPath "$Name.png"))
    try {
        if($bmp.Width -ne $Frame.Bitmap[0] -or $bmp.Height -ne $Frame.Bitmap[1]){throw 'Frame mismatch'}
        $scale=$Frame.Scale
        $a,$b,$w,$h=$Frame.Canvas
        $x0=[int][math]::Ceiling(($a-$w/2)*$scale)+3
        $x1=[int][math]::Floor(($a+$w/2)*$scale)-3
        $y0=[int][math]::Ceiling(($b-$h/2)*$scale)+3
        $y1=[int][math]::Floor(($b+$h/2)*$scale)-3
        $area=[Drawing.Rectangle]::FromLTRB($x0,$y0,$x1,$y1)
        if ($area.Width -le 0 -or $area.Height -le 0 -or $area.Left -lt 0 -or $area.Top -lt 0 -or
            $area.Right -gt $bmp.Width -or $area.Bottom -gt $bmp.Height){throw "Invalid viewport for $Name"}
        $pixels=$bmp.LockBits($area,[Drawing.Imaging.ImageLockMode]::ReadOnly,[Drawing.Imaging.PixelFormat]::Format32bppArgb)
        try {
            $size=$area.Width*4
            $data=[byte[]]::new($size*$area.Height)
            for($y=0;$y -lt $area.Height;$y++){
                [Runtime.InteropServices.Marshal]::Copy([IntPtr]::Add($pixels.Scan0,$y*$pixels.Stride),$data,$y*$size,$size)
            }
            return ,$data
        }finally{$bmp.UnlockBits($pixels)}
    }finally{$bmp.Dispose()}
}
$rows=foreach($frame in $f.Frames){
    if ($frame.Percent -in 0,100){continue}
    $prefix=if($frame.Name.StartsWith('resize-')){'resize-'}elseif($frame.Dark){'pure-'}else{'light-pure-'}
    foreach($name in ($prefix+'old'),($prefix+'new')){
        $ref=$measured[$name]
        if ($frame.Geometry -cne $ref.Geometry -or $frame.Dark -ne $ref.Dark -or
            ($frame.Bitmap -join ',') -cne ($ref.Bitmap -join ',') -or ($frame.Canvas -join ',') -cne ($ref.Canvas -join ',')){
            throw "Different geometry or background for $name"
        }
    }
    $img=Read-FramePixels $frame.Name $frame
    $a=Read-FramePixels ($prefix+'old') $frame
    $b=Read-FramePixels ($prefix+'new') $frame
    $s=[SgVisibleBlendPixels]::Summary($a,$b,$img,$frame.Percent,$(if($frame.Percent -in 25,50,75){2}else{3}))
    [pscustomobject]@{Frame=$frame.Name; Pixels=[int]($img.Length/4); Peak=$s[0]; Outside=$s[1]; Exact=$s[2]; One=$s[3]; Two=$s[4]; Larger=$s[5]}
}
$rows|Format-Table -AutoSize|Out-Host
$n=($rows|Measure-Object Pixels -Sum).Sum
$m=($rows|Measure-Object Peak -Maximum).Maximum
$bad=($rows|Measure-Object Outside -Sum).Sum
Write-Host "Compared $n pixel locations in $($rows.Count) frames, maximum error $m, outside tolerance $bad."
if($rows.Count -ne 11 -or $bad -ne 0){throw 'Interpolated colors differ from measured display endpoints'}
[pscustomobject]@{Program=$f.SHA256; Frames=$rows.Count; PixelLocations=$n; MaximumError=$m; OutsideTolerance=$bad; Passed=$true}
