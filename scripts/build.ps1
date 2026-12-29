#Requires -Version 7.2
[CmdletBinding()]
param([switch] $Offline,[switch] $Test,[switch] $Diagnostics,[switch] $Package,[switch] $Separate,[switch] $Lint,[ValidateRange(1,64)][int] $Jobs=4)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$before = [Environment]::GetEnvironmentVariables('Process')
$lockBefore = (Get-FileHash "$root\Cargo.lock").Hash
Push-Location -LiteralPath $root
try {
    if ($Diagnostics -and $Package) { throw 'Diagnostics cannot be shipped in a release package.' }
    if ($Diagnostics -and !$env:REVGROVE_OUTPUT_ROOT) { $env:REVGROVE_OUTPUT_ROOT=Join-Path $root 'target\diagnostics' }
    $features=@()
    if ($Diagnostics) { $features = @('--features', 'revgrove/ui-diagnostics') }
    . "$PSScriptRoot\env.ps1"
    $env:CARGO_BUILD_JOBS = "$Jobs"
    if ($Offline) { $env:CARGO_NET_OFFLINE = 'true' }
    function Invoke-ProjectCargo {
        & "$env:CARGO_HOME\bin\cargo.exe" @args
        if ($LASTEXITCODE) { throw "cargo failed ($LASTEXITCODE)" }
    }
    $null=New-Item -ItemType Directory -Force $env:CARGO_TARGET_DIR
    & "$PSScriptRoot\Test-Tools.ps1" | Tee-Object -FilePath "$env:CARGO_TARGET_DIR\toolchain.json"
    $env:CARGO_BUILD_JOBS="$Jobs"
    if ($Offline) { $env:CARGO_NET_OFFLINE='true' }
    Invoke-ProjectCargo fetch --locked --target $sgTriple
    & "$PSScriptRoot\shaders.ps1"
    Invoke-ProjectCargo build --release --locked -p revgrove @features
    if ($Test) {
        Invoke-ProjectCargo fmt --all --check
        # The release gate requires zero filtered or ignored checks. Include
        # manual timing fixtures, which carry correctness assertions too.
        $testArgs=@('--','--include-ignored')
        Invoke-ProjectCargo test --release --locked --workspace @features @testArgs
    }
    if ($Lint) {
        # PowerShell strips a bare -- when calling a PowerShell function.
        # Pass it as data so Clippy, rather than cargo check, sees -D warnings.
        $diagnosticsArgs=@('--','-D','warnings')
        Invoke-ProjectCargo clippy --release --locked --workspace --all-targets @features @diagnosticsArgs
    }
    $exe=Join-Path $env:CARGO_TARGET_DIR 'release\revgrove.exe'
    if (!$Diagnostics) {
        # Inspect bytes without executing or patching the PE. Panic source
        # names in dependencies used to expose the full local profile path.
        $image=[Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($exe))
        foreach ($folder in @($root,$sgTools,$env:USERPROFILE,$env:CARGO_TARGET_DIR)) {
            if ([string]::IsNullOrWhiteSpace($folder)) {continue}
            foreach ($prefix in @($folder,$folder.Replace('\','/'))) {
                foreach ($encoding in @([Text.Encoding]::UTF8,[Text.Encoding]::Unicode)) {
                    $marker=[Text.Encoding]::Latin1.GetString($encoding.GetBytes($prefix))
                    if ($image.Contains($marker,[StringComparison]::OrdinalIgnoreCase)) {
                        throw 'Portable executable includes a local source, toolchain or user profile path'
                    }
                }
            }
        }
        $image=$null
        Write-Host 'Portable path check passed (UTF-8 and UTF-16).'
    }
    if ($Package) {
        if ($sgIsCandidate) { throw 'Do not package a candidate as a baseline release.' }
        & "$PSScriptRoot\package.ps1" -Exe $exe -Target $sgTriple -Separate:$Separate
    }
    if ($Test -and $Lint -and $Offline -and !$Diagnostics) {
        $digest=(Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
        Write-Host "Release verification passed (locked offline tests, fmt and strict Clippy) SHA256 $digest"
    }
    Get-Item -LiteralPath $exe | Select-Object FullName,Length,LastWriteTime
} finally {
    Pop-Location
    foreach ($key in [Environment]::GetEnvironmentVariables().Keys) {
        if (!$before.Contains($key)) { [Environment]::SetEnvironmentVariable($key,[NullString]::Value,'Process') }
    }
    foreach ($key in $before.Keys) { [Environment]::SetEnvironmentVariable($key,$before[$key],'Process') }
    if ($lockBefore -ne (Get-FileHash "$root\Cargo.lock").Hash) { throw 'Unexpected Cargo.lock modification' }
}