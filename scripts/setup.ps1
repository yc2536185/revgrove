#Requires -Version 7.2
[CmdletBinding()]
param([switch]$Offline,[string]$LlvmSource,[string]$SdkSource,[switch]$AcceptSdkLicense)
$ErrorActionPreference = 'Stop'
$old = [Environment]::GetEnvironmentVariables('Process')
$project = Split-Path $PSScriptRoot
Push-Location -LiteralPath $project
try {
    $env:REVGROVE_TOOLCHAIN_ROOT = "$project\.toolchain"
    $env:PATH = "$PSHOME;$env:SystemRoot\System32;$env:SystemRoot"
    $env:REVGROVE_OUTPUT_ROOT=$null
    & "$PSScriptRoot\setup-rust.ps1" -Offline:$Offline
    $native = if ($Offline) { @{ Offline=$true } } else { @{ Download=$true } }
    & "$PSScriptRoot\setup-llvm.ps1" @native -SourceRoot $LlvmSource
    & "$PSScriptRoot\setup-sdk.ps1" @native -SourceRoot $SdkSource -AcceptSdkLicense:$AcceptSdkLicense
    $gitLock = (Get-Content "$PSScriptRoot\tools.lock.json" -Raw | ConvertFrom-Json).git
    $zip = "$project\.toolchain\cache\MinGit.zip"
    if (!(Test-Path -LiteralPath $zip)) {
        if ($Offline) { throw "Missing $zip" }
        Invoke-WebRequest -Uri $gitLock.url -OutFile "$zip.part" -TimeoutSec 300
        if ((Get-FileHash "$zip.part").Hash -ne $gitLock.sha256) { throw 'MinGit download mismatch' }
        Move-Item -LiteralPath "$zip.part" -Destination $zip
    }
    if ((Get-FileHash $zip).Hash -ne $gitLock.sha256) { throw 'MinGit archive mismatch' }
    if (!(Test-Path "$project\.toolchain\git")) {
        [IO.Compression.ZipFile]::ExtractToDirectory($zip,"$project\.toolchain\git")
    }
    . "$PSScriptRoot\env.ps1"
    & "$PSScriptRoot\Test-Tools.ps1" -Full
    if ($Offline) { $env:CARGO_NET_OFFLINE='true' }
    cargo.exe fetch --locked --target $sgTriple
    if ($LASTEXITCODE) { throw 'Cargo fetch failed' }
    & "$PSScriptRoot\shaders.ps1"
} finally {
    Pop-Location
    foreach ($key in [Environment]::GetEnvironmentVariables().Keys) {
        if (!$old.Contains($key)) { [Environment]::SetEnvironmentVariable($key,[NullString]::Value,'Process') }
    }
    foreach ($key in $old.Keys) { [Environment]::SetEnvironmentVariable($key,$old[$key],'Process') }
}