#Requires -Version 7.2
# Dot source in a project shell. Never writes the machine/user environment.
if (!$IsWindows -or ![Environment]::Is64BitProcess) { throw 'Use 64-bit PowerShell on Windows.' }
$sgProject = Split-Path $PSScriptRoot
$sgTools = if ($env:REVGROVE_TOOLCHAIN_ROOT) { [IO.Path]::GetFullPath($env:REVGROVE_TOOLCHAIN_ROOT) } else { Join-Path $sgProject '.toolchain' }
$sgSdk = Join-Path $sgTools 'windows-sdk'
$sgLlvm = Join-Path $sgTools 'llvm\bin'
$sgToolsLock = Get-Content "$PSScriptRoot\tools.lock.json" -Raw | ConvertFrom-Json
$sgVersion = [regex]::Match((Get-Content "$sgProject\rust-toolchain.toml" -Raw),'(?m)^channel\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"').Groups[1].Value
$sgTriple = 'x86_64-pc-windows-msvc'
$sgIsCandidate = $sgProject -match '[\\/]\.upgrade[\\/]'
if (!$sgVersion -or (!$sgIsCandidate -and $sgVersion -ne $sgToolsLock.rust.version)) { throw 'Unapproved rust-toolchain.toml version' }
foreach ($name in [Environment]::GetEnvironmentVariables().Keys) {
    if ($name -match '^(CARGO($|_)|RUST(C|DOC|UP|FLAGS|_)(.*)|CL$|_CL_$|LINK$|_LINK_$|CC($|_)|CXX($|_)|AR($|_)|CFLAGS|CXXFLAGS|VSINSTALLDIR|VCINSTALLDIR|VCTools|WindowsSDK|LIBPATH$|GPUI_FXC_PATH$|REVGROVE_TOOLKIT$|REVGROVE_CANDIDATE$|GIT_.*)') {
        [Environment]::SetEnvironmentVariable($name,[NullString]::Value,'Process')
    }
}
if ($sgIsCandidate) { $env:REVGROVE_CANDIDATE = '1' }
$env:CARGO_HOME = "$sgTools\cargo"
$env:RUSTUP_HOME = "$sgTools\rustup"
# Dependency file!() and panic locations otherwise include the developer's
# absolute Cargo home. Encoded flags preserve paths containing spaces as one
# argument. Apply after clearing inherited Cargo settings in this process.
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:CARGO_HOME\registry\src=rust-crates"
$env:RUSTUP_AUTO_INSTALL = '0'
$env:CARGO_TARGET_DIR = if ($env:REVGROVE_OUTPUT_ROOT) { [IO.Path]::GetFullPath($env:REVGROVE_OUTPUT_ROOT) } else { Join-Path $sgProject 'target' }
$env:PATH = "$env:CARGO_HOME\bin;$sgLlvm;$sgTools\git\cmd;$PSHOME;$env:SystemRoot\System32;$env:SystemRoot;$env:SystemRoot\System32\Wbem"
$env:LIB = "$sgSdk\crt\lib\x86_64;$sgSdk\sdk\lib\ucrt\x86_64;$sgSdk\sdk\lib\um\x86_64"
$env:INCLUDE = "$sgSdk\crt\include;$sgSdk\sdk\include\ucrt;$sgSdk\sdk\include\shared;$sgSdk\sdk\include\um;$sgSdk\sdk\include\winrt"
$env:CC = "$sgLlvm\clang-cl.exe"
$env:CXX = $env:CC
$env:AR = "$sgLlvm\llvm-lib.exe"
$env:RC_x86_64_pc_windows_msvc = "$sgLlvm\llvm-rc.exe"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = "$sgLlvm\lld-link.exe"
$env:CARGO_HTTP_MULTIPLEXING = 'false'
$env:CARGO_BUILD_JOBS = '4'
$env:RUST_TEST_THREADS = '2'
$env:GPUI_SHADERS_DIR = "$env:CARGO_TARGET_DIR\native-shaders"
$env:GIT_CONFIG_NOSYSTEM = '1'
$env:GIT_CONFIG_GLOBAL = 'NUL'
$env:GIT_TERMINAL_PROMPT = '0'
$env:GIT_ALLOW_PROTOCOL = 'file'
foreach ($required in @("$env:CARGO_HOME\bin\rustup.exe","$env:CARGO_HOME\bin\cargo.exe",$env:CC,$env:AR,$env:RC_x86_64_pc_windows_msvc,$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER)+($env:LIB -split ';')+($env:INCLUDE -split ';')) {
    if (!(Test-Path -LiteralPath $required)) { throw "Missing $required. Run scripts\setup.ps1." }
}
Push-Location -LiteralPath $sgProject
try {
    $sgActive = & "$env:CARGO_HOME\bin\rustup.exe" show active-toolchain
    if ($LASTEXITCODE -or !$sgActive.StartsWith("$sgVersion-$sgTriple ") -or !$sgActive.Contains('rust-toolchain.toml')) {
        throw "Wrong project toolchain '$sgActive'. Check rustup overrides or run setup.ps1."
    }
} finally { Pop-Location }
