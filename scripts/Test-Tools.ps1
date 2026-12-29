#Requires -Version 7.2
[CmdletBinding()]
param([switch]$Full)
$ErrorActionPreference = 'Stop'
$project = Split-Path $PSScriptRoot
Push-Location $project
try {
    . "$PSScriptRoot\env.ps1"
    $llvm = Get-Content "$PSScriptRoot\llvm.lock.json" -Raw | ConvertFrom-Json -AsHashtable
    $sdk = Get-Content "$PSScriptRoot\sdk.lock.json" -Raw | ConvertFrom-Json
    function Assert-SgBinary($file,$hash) {
        if ((Get-FileHash -LiteralPath $file).Hash -ne $hash) { throw "Unapproved binary $file" }
    }
    foreach ($key in $llvm.binaries.Keys) { Assert-SgBinary "$sgLlvm\$key" $llvm.binaries[$key] }
    foreach ($name in 'cargo','rustc','rustup','cargo-fmt','cargo-clippy','rustdoc','rustfmt','clippy-driver') {
        $resolved = (Get-Command "$name.exe" -CommandType Application | Select-Object -First 1).Source
        if ($resolved -ne "$env:CARGO_HOME\bin\$name.exe") { throw "Unexpected proxy: $resolved" }
        Assert-SgBinary $resolved $sgToolsLock.rustup.sha256
    }
    Assert-SgBinary "$sgTools\git\cmd\git.exe" $sgToolsLock.git.cmdSha256
    Assert-SgBinary "$sgTools\git\mingw64\bin\git.exe" $sgToolsLock.git.exeSha256
    Assert-SgBinary "$env:windir\System32\d3dcompiler_47.dll" $sgToolsLock.shader.compilerSha256
    if ((Get-Command git.exe -CommandType Application | Select-Object -First 1).Source -ne "$sgTools\git\cmd\git.exe") { throw 'External Git detected' }
    if ($Full) {
        if ($sgTools -ne "$project\.toolchain") { throw 'Run full archive verification in the installation workspace.' }
        & "$PSScriptRoot\setup-llvm.ps1" -VerifyOnly -Offline -Test | Out-Host
        & "$PSScriptRoot\setup-sdk.ps1" -VerifyOnly -Offline | Out-Host
    }
    $rustc = rustc.exe -Vv
    $manifest = [ordered]@{
        rustup = $sgActive
        rustc = $rustc[0]
        cargo = (cargo.exe -V)
        fmt = (rustfmt.exe -V)
        clippy = (cargo.exe clippy -V)
        git = (git.exe --version)
        llvm = $llvm.version
        sdk = $sdk.sdk
        crt = $sdk.crt
        shader = $sgToolsLock.shader.compilerVersion
        compiler = (rustup.exe which rustc)
        cargoExe = (rustup.exe which cargo)
        linker = $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
        remapCargoSources = ($env:CARGO_ENCODED_RUSTFLAGS -ceq "--remap-path-prefix=$env:CARGO_HOME\registry\src=rust-crates")
        lockSha256 = (Get-FileHash Cargo.lock).Hash
    }
    if (!$manifest.remapCargoSources) { throw 'Missing the private Cargo source path mapping' }
    if (!$manifest.clippy -or !$manifest.fmt -or !$manifest.git -or
        !$manifest.rustc.StartsWith("rustc $sgVersion ") -or !$manifest.cargo.StartsWith("cargo $sgVersion ") -or
        $rustc -notcontains "host: $sgTriple" -or $manifest.git -ne "git version $($sgToolsLock.git.version)" -or
        !$manifest.compiler.StartsWith("$env:RUSTUP_HOME\toolchains\$sgVersion-$sgTriple\bin\") -or
        !$manifest.cargoExe.StartsWith("$env:RUSTUP_HOME\toolchains\$sgVersion-$sgTriple\bin\")) { throw "Unexpected toolchain: $($manifest | ConvertTo-Json)" }
    if (!$sgIsCandidate -and $rustc -notcontains "commit-hash: $($sgToolsLock.rust.commit)") { throw 'Unexpected compiler revision' }
    $manifest | ConvertTo-Json
} finally { Pop-Location }