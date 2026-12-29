# Compile bytecode from exactly the renderer in the active workspace's lockfile.
$ErrorActionPreference='Stop'
$lock = Get-Content "$PSScriptRoot\tools.lock.json" -Raw | ConvertFrom-Json
$version = [regex]::Match((Get-Content "$PSScriptRoot\..\Cargo.lock" -Raw),'(?m)^name = "gpui_renderer_d3d11"\r?\nversion = "([^"]+)"').Groups[1].Value
if (!$version) { throw 'Renderer not found in Cargo.lock' }
$source = @(Get-Item "$env:CARGO_HOME\registry\src\*\gpui_renderer_d3d11-$version\src\shaders.hlsl")
if ($source.Count -ne 1) { throw 'Expected one renderer source. Run setup.ps1 first.' }
$hlsl = (Get-FileHash -LiteralPath $source[0].FullName).Hash
$compiler = Get-Item "$env:SystemRoot\System32\d3dcompiler_47.dll"
$compilerHash = (Get-FileHash -LiteralPath $compiler.FullName).Hash
if ($compilerHash -ne $lock.shader.compilerSha256) { throw "Windows D3DCompiler changed. Revalidate Windows graphics before updating tools.lock.json ($compilerHash)." }
if (!$env:REVGROVE_CANDIDATE -and ($hlsl -ne $lock.shader.sourceSha256 -or $version -ne $lock.shader.renderer)) {
    throw 'GPUI renderer differs from baseline. Validate in an isolated upgrade workspace.'
}
if (!('SgNativeShaders' -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class SgNativeShaders {
    [DllImport("d3dcompiler_47.dll", ExactSpelling=true, CharSet=CharSet.Ansi)]
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    static extern int D3DCompile(byte[] source, UIntPtr len, string file, IntPtr defines,
        IntPtr include, string entry, string profile, uint flags, uint flags2, out IntPtr shader, out IntPtr errors);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate IntPtr Buffer(IntPtr self);
    static IntPtr Get(IntPtr blob, int ordinal) =>
        Marshal.GetDelegateForFunctionPointer<Buffer>(Marshal.ReadIntPtr(Marshal.ReadIntPtr(blob), ordinal * IntPtr.Size))(blob);
    public static byte[] Compile(byte[] source, string entry, string profile) {
        int hr=D3DCompile(source,(UIntPtr)source.Length,"shaders.hlsl",IntPtr.Zero,IntPtr.Zero,
                        entry,profile,1u<<15,0,out var shader,out var errors);
        try {
            if (hr<0) throw new Exception(errors!=IntPtr.Zero ? Marshal.PtrToStringAnsi(Get(errors,3)) : "D3DCompile failed: "+hr);
            byte[] result=new byte[checked((int)Get(shader,4).ToInt64())];
            Marshal.Copy(Get(shader,3),result,0,result.Length);
            return result;
        } finally {
            if (errors!=IntPtr.Zero) Marshal.Release(errors);
            if (shader!=IntPtr.Zero) Marshal.Release(shader);
        }
    }
}
"@
}
$bytes = [IO.File]::ReadAllBytes($source[0].FullName)
$null = New-Item -ItemType Directory -Force $env:GPUI_SHADERS_DIR
$count = 0
foreach ($name in $lock.shader.modules) {
    foreach ($stage in 'vs','ps') {
        $entry = if ($stage -eq 'vs') { $name + '_vertex' } else { $name + '_fragment' }
        $result = [SgNativeShaders]::Compile($bytes,$entry,"$($stage)_4_1")
        if ([Text.Encoding]::ASCII.GetString($result,0,4) -ne 'DXBC') { throw "Invalid shader $entry" }
        $file = Join-Path $env:GPUI_SHADERS_DIR "$($name)_$stage.cso"
        if (!(Test-Path -LiteralPath $file) -or (Get-FileHash -LiteralPath $file).Hash -ne [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($result))) {
            [IO.File]::WriteAllBytes($file,$result)
        }
        $count++
    }
}
Write-Host "GPUI $version, D3DCompiler $($compiler.VersionInfo.ProductVersion), $count shaders, HLSL $hlsl"