#Requires -Version 7.2
# Reconstruct ICO group 1 from the PE without executing the application.
# The single editable master is app/src/brand_icon.rs.
[CmdletBinding()]
param(
    [string]$Exe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string]$PreviewDirectory,
    [switch]$Update
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or ![Environment]::Is64BitProcess) {throw 'Windows x64 required.'}
$root=Split-Path $PSScriptRoot
$program=Get-Item -LiteralPath $Exe
$meta=$program.VersionInfo
if ($meta.ProductName -cne 'RevGrove' -or $meta.FileDescription -cne 'RevGrove' -or
    $meta.OriginalFilename -cne 'revgrove.exe' -or $meta.InternalName -cne 'revgrove') {
    throw 'Incorrect Windows version information.'
}
if (!('RevGroveIconResource' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class RevGroveIconResource {
    [DllImport("kernel32", EntryPoint="LoadLibraryExW", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr Load(string name, IntPtr file, uint flags);
    [DllImport("kernel32", SetLastError=true)] static extern bool FreeLibrary(IntPtr mod);
    [DllImport("kernel32", EntryPoint="FindResourceW", SetLastError=true)]
    static extern IntPtr Find(IntPtr mod, IntPtr name, IntPtr type);
    [DllImport("kernel32", SetLastError=true)] static extern IntPtr LoadResource(IntPtr mod, IntPtr res);
    [DllImport("kernel32", SetLastError=true)] static extern uint SizeofResource(IntPtr mod, IntPtr res);
    [DllImport("kernel32")] static extern IntPtr LockResource(IntPtr res);
    static byte[] Read(IntPtr lib, int id, int type) {
        IntPtr resource=Find(lib,(IntPtr)id,(IntPtr)type);
        if(resource==IntPtr.Zero)throw new Win32Exception();
        var n=SizeofResource(lib,resource);
        if(n<6||n>1024*1024)throw new InvalidDataException("Invalid resource length");
        var ptr=LockResource(LoadResource(lib,resource));
        if(ptr==IntPtr.Zero)throw new Win32Exception();
        var bytes=new byte[n];
        Marshal.Copy(ptr,bytes,0,(int)n);
        return bytes;
    }
    public static byte[] Group(string file) {
        var lib=Load(file,IntPtr.Zero,0x22);
        if(lib==IntPtr.Zero)throw new Win32Exception();
        try {
            var g=Read(lib,1,14);
            var n=BitConverter.ToUInt16(g,4);
            if(n!=10||g.Length!=6+14*n||BitConverter.ToInt32(g,0)!=65536)
                throw new InvalidDataException("Invalid icon group");
            using var output=new MemoryStream();
            using var entries=new BinaryWriter(output);
            using var payload=new MemoryStream();
            entries.Write(g,0,6);
            for(int i=0;i<n;i++){
                int o=6+14*i;
                var bytes=Read(lib,BitConverter.ToUInt16(g,o+12),3);
                if(bytes.Length!=BitConverter.ToInt32(g,o+8))throw new InvalidDataException();
                entries.Write(g,o,12);
                entries.Write(6+16*n+(int)payload.Length);
                payload.Write(bytes,0,bytes.Length);
            }
            payload.Position=0;
            payload.CopyTo(output);
            return output.ToArray();
        } finally {FreeLibrary(lib);}
    }
}
'@
}
Add-Type -AssemblyName System.Drawing
$ico=[RevGroveIconResource]::Group($program.FullName)
$assets=Join-Path $root 'assets'
if ($Update) {[void][IO.Directory]::CreateDirectory($assets)}
if ($PreviewDirectory) {[void][IO.Directory]::CreateDirectory($PreviewDirectory)}
$sizes=@(16,20,24,32,40,48,64,96,128,256)
for ($i=0;$i -lt $sizes.Count;$i++) {
    $n=$sizes[$i]
    $p=6+16*$i
    $o=[BitConverter]::ToInt32($ico,$p+12)
    if ($ico[$p] -ne ($n%256) -or $ico[$p+1] -ne ($n%256) -or
        [BitConverter]::ToInt32($ico,$o) -ne 40 -or [BitConverter]::ToInt32($ico,$o+4) -ne $n -or
        [BitConverter]::ToInt32($ico,$o+8) -ne 2*$n -or [BitConverter]::ToInt16($ico,$o+14) -ne 32) {
        throw "Unexpected bitmap at $n pixels"
    }
    $format=[Drawing.Imaging.PixelFormat]::Format32bppArgb
    $bmp=[Drawing.Bitmap]::new($n,$n,$format)
    try {
        $r=[Drawing.Rectangle]::new(0,0,$n,$n)
        $lock=$bmp.LockBits($r,[Drawing.Imaging.ImageLockMode]::WriteOnly,$format)
        try {
            for ($y=0;$y -lt $n;$y++) {
                [Runtime.InteropServices.Marshal]::Copy($ico,$o+40+4*$n*($n-$y-1),
                    [IntPtr]::Add($lock.Scan0,$y*$lock.Stride),4*$n)
            }
        } finally {$bmp.UnlockBits($lock)}
        # The crown is solid. The other three nodes reveal the tile underneath.
        if ($bmp.GetPixel(0,0).A -ne 0 -or $bmp.GetPixel($n/2,[int]($n*.18)).R -lt 211) {throw "Invalid top node at $n"}
        foreach ($node in @(@(.243,.45),@(.754,.362),@(.5,.794))) {
            $x=[int][math]::Floor($n*$node[0])
            $y=[int][math]::Floor($n*$node[1])
            $color=$bmp.GetPixel($x,$y)
            if ($color.R -ge 160 -or $color.A -ne 255) {throw "Closed counter at $n"}
        }
        if ($PreviewDirectory) {$bmp.Save((Join-Path $PreviewDirectory "revgrove-$n.png"),[Drawing.Imaging.ImageFormat]::Png)}
        if ($n -eq 256) {
            $png=Join-Path $assets 'revgrove.png'
            if ($Update) {$bmp.Save($png,[Drawing.Imaging.ImageFormat]::Png)}
            $stored=[Drawing.Bitmap]::new($png)
            try {
                if ($stored.Width -ne $n -or $stored.Height -ne $n) {throw 'Incorrect preview dimensions.'}
                for ($y=0;$y -lt $n;$y++) {for ($x=0;$x -lt $n;$x++) {
                    if ($bmp.GetPixel($x,$y).ToArgb() -ne $stored.GetPixel($x,$y).ToArgb()) {throw 'Preview pixels differ.'}
                }}
            } finally {$stored.Dispose()}
        }
    } finally {$bmp.Dispose()}
}
$iconPath=Join-Path $assets 'revgrove.ico'
if ($Update) {[IO.File]::WriteAllBytes($iconPath,$ico)}
if (![Linq.Enumerable]::SequenceEqual($ico,[IO.File]::ReadAllBytes($iconPath))) {throw 'Refresh the checked-in icon from the current build.'}
[pscustomobject]@{Product=$meta.ProductName;Version=$meta.ProductVersion;Sizes=$sizes;IconSHA256=(Get-FileHash -LiteralPath $iconPath).Hash;ExeSHA256=(Get-FileHash -LiteralPath $program.FullName).Hash}
