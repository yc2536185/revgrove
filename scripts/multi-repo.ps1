#Requires -Version 7.2
[CmdletBinding()]
param([ValidateRange(1, 20)][int] $Runs = 1)

$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'This benchmark targets Git for Windows.' }
. (Join-Path $PSScriptRoot 'env.ps1')
$root = Split-Path -Parent $PSScriptRoot
$runDir = Join-Path $root ('.local\multi-repo\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $runDir
Write-Host "Artifacts $runDir"
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
$lib = Join-Path $runDir 'librevgrove_git.rlib'
$exe = Join-Path $runDir 'multi_repo.exe'

# Build only the Git library and its driver. Avoid locking the GPUI Cargo target.
$flags = @('--edition=2024', '-D', 'warnings', '-C', 'opt-level=3')
if ($env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER) {
    $flags += @('-C', "linker=$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER")
}
rustc @flags --crate-name revgrove_git --crate-type lib (Join-Path $root 'crates\git\src\lib.rs') -o $lib
if ($LASTEXITCODE) { throw "revgrove-git compilation failed ($LASTEXITCODE)" }
rustc @flags (Join-Path $root 'crates\git\examples\multi_repo.rs') --extern "revgrove_git=$lib" -o $exe
if ($LASTEXITCODE) { throw "Driver compilation failed ($LASTEXITCODE)" }

$info = [Diagnostics.ProcessStartInfo]::new($exe)
$info.WorkingDirectory = $runDir
$info.CreateNoWindow = $true
$info.UseShellExecute = $false
$info.RedirectStandardOutput = $true
$info.RedirectStandardError = $true
$info.ArgumentList.Add([string] $Runs)
$vars = $info.Environment
foreach ($key in @($vars.Keys)) {
    if ($key -match '^(GIT_|REVGROVE_|XDG_)') { $null = $vars.Remove($key) }
}
$vars['REVGROVE_BENCH_GIT'] = $git
$vars['GIT_CEILING_DIRECTORIES'] = $runDir
$vars['GIT_CONFIG_GLOBAL'] = Join-Path $runDir 'bench.gitconfig'
$vars['GIT_CONFIG_NOSYSTEM'] = '1'
$vars['GIT_ALLOW_PROTOCOL'] = 'file'
$vars['GIT_TERMINAL_PROMPT'] = '0'
$vars['GIT_TEMPLATE_DIR'] = Join-Path $runDir 'empty-template'
$vars['HOME'] = Join-Path $runDir 'home'
$vars['LC_ALL'] = 'C'
$null = New-Item -ItemType Directory -Path $vars['GIT_TEMPLATE_DIR'], $vars['HOME']
@'
[user]
    name = RevGrove Bench
    email = bench@example.invalid
[core]
    autocrlf = false
    hooksPath = .disabled-hooks
[commit]
    gpgSign = false
'@ | Set-Content -LiteralPath $vars['GIT_CONFIG_GLOBAL'] -Encoding utf8NoBOM

[ordered]@{
    Started = (Get-Date).ToString('o')
    OS = [Environment]::OSVersion.VersionString
    CPU = $env:PROCESSOR_IDENTIFIER
    Git = & $git --version
    Rust = rustc --version
    Runs = $Runs
    Workers = 4
    Independent = 24
    Linked = 6
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $runDir 'metadata.json') -Encoding utf8NoBOM

$process = [Diagnostics.Process]::Start($info)
try {
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $stderr = $process.StandardError.ReadToEndAsync()
    $process.WaitForExit()
    $outText = $stdout.GetAwaiter().GetResult()
    $errText = $stderr.GetAwaiter().GetResult()
    $outText | Set-Content -LiteralPath (Join-Path $runDir 'run.log') -Encoding utf8NoBOM
    if ($process.ExitCode) { throw "Multi-repository checks failed ($($process.ExitCode)) $errText" }
    Write-Host $outText.Trim()
} finally {
    $process.Dispose()
}

Import-Csv -LiteralPath (Join-Path $runDir 'summary.csv') | Format-Table -AutoSize
