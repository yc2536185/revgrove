#Requires -Version 7.2
# Run the app's pure gesture tests against the real graph viewport without GPUI.
$ErrorActionPreference = 'Stop'
$before = [Environment]::GetEnvironmentVariables('Process')
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    . "$PSScriptRoot\env.ps1"
    $out = Join-Path $env:CARGO_TARGET_DIR 'history-pan'
    $null = New-Item -ItemType Directory -Force -Path $out
    $lib = Join-Path $out 'librevgrove_graph.rlib'
    $exe = Join-Path $out 'history-pan.exe'
    $flags = @('--edition=2024', "--target=$sgTriple", '-D', 'warnings',
        '-C', 'codegen-units=1', '-C', "linker=$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER")
    rustc @flags --crate-name revgrove_graph --crate-type lib crates\graph\src\lib.rs -o $lib
    if ($LASTEXITCODE) { throw "Graph compilation failed ($LASTEXITCODE)" }
    rustc @flags --test app\src\history_pan.rs --extern "revgrove_graph=$lib" -o $exe
    if ($LASTEXITCODE) { throw "Model compilation failed ($LASTEXITCODE)" }
    & $exe
    if ($LASTEXITCODE) { throw "History pan tests failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
    foreach ($key in [Environment]::GetEnvironmentVariables().Keys) {
        if (!$before.Contains($key)) { [Environment]::SetEnvironmentVariable($key,[NullString]::Value,'Process') }
    }
    foreach ($key in $before.Keys) { [Environment]::SetEnvironmentVariable($key,$before[$key],'Process') }
}
