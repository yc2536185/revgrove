#Requires -Version 7.2
[CmdletBinding()]
param([switch]$Offline)
$ErrorActionPreference = 'Stop'
$project = Split-Path $PSScriptRoot
$tools = Join-Path $project '.toolchain'
$lock = Get-Content "$PSScriptRoot\tools.lock.json" -Raw | ConvertFrom-Json
$version = $lock.rust.version
$triple = $lock.rust.host
$cache = Join-Path $tools 'cache\rust'
$dist = Join-Path $cache 'dist'
$env:CARGO_HOME = Join-Path $tools 'cargo'
$env:RUSTUP_HOME = Join-Path $tools 'rustup'
$bin = Join-Path $env:CARGO_HOME 'bin'
$env:RUSTUP_AUTO_INSTALL = '0'
$env:RUSTUP_TOOLCHAIN = $null
$env:RUSTUP_UPDATE_ROOT = $null
$null = New-Item -ItemType Directory -Force $cache,$dist,$bin,$env:RUSTUP_HOME
function Get-RustArchive([string]$Url,[string]$Sha,[string]$File) {
    if (!(Test-Path -LiteralPath $File)) {
        if ($Offline) { throw "Missing offline component $File" }
        Write-Host "Downloading $Url"
        $null = New-Item -ItemType Directory -Force (Split-Path $File)
        & "$env:SystemRoot\System32\curl.exe" -fsSL --connect-timeout 15 --max-time 240 --retry 2 $Url -o "$File.part"
        if ($LASTEXITCODE -or (Get-FileHash "$File.part").Hash -ne $Sha) { throw "Download or SHA256 failed: $Url" }
        Move-Item -LiteralPath "$File.part" -Destination $File
    }
    if ((Get-FileHash -LiteralPath $File).Hash -ne $Sha) { throw "SHA256 mismatch: $File" }
}
# The pinned executable is the multicall rustup binary. Its proxy names
# select the program, without an installer modifying the Windows user profile.
Get-RustArchive "https://static.rust-lang.org/rustup/archive/$($lock.rustup.version)/$triple/rustup-init.exe" $lock.rustup.sha256 "$cache\rustup-init.exe"
foreach ($name in 'rustup','rustc','rustdoc','cargo','rustfmt','cargo-fmt','clippy-driver','cargo-clippy') {
    $file = Join-Path $bin "$name.exe"
    if (!(Test-Path -LiteralPath $file)) {
        if ($name -eq 'rustup') { Copy-Item -LiteralPath "$cache\rustup-init.exe" -Destination $file }
        else { $null=New-Item -ItemType HardLink -Path $file -Target "$bin\rustup.exe" }
    }
    if ((Get-FileHash -LiteralPath $file).Hash -ne $lock.rustup.sha256) { throw "Unexpected rustup proxy $file" }
}
$manifest = "channel-rust-$version.toml"
Get-RustArchive "https://static.rust-lang.org/dist/$manifest" $lock.rust.manifestSha256 "$dist\$manifest"
"$($lock.rust.manifestSha256)  $manifest" | Set-Content "$dist\$manifest.sha256" -Encoding ascii
$contents = Get-Content "$dist\$manifest" -Raw
foreach ($pkg in 'cargo','rust-std','rustc','rustfmt-preview','clippy-preview') {
    $prefix = [regex]::Escape("[pkg.$pkg.target.$triple]")
    $section = [regex]::Match($contents, "(?ms)^$prefix[^\[]+").Value
    $archive = [regex]::Match($section,'(?m)^xz_url\s*=\s*"https://static.rust-lang.org/dist/([0-9-]+/[a-zA-Z0-9_.-]+\.tar\.xz)"').Groups[1].Value
    $hash = [regex]::Match($section,'(?m)^xz_hash\s*=\s*"([a-f0-9]{64})"').Groups[1].Value
    if (!$archive -or !$hash) { throw "Missing $pkg in pinned manifest" }
    Get-RustArchive "https://static.rust-lang.org/dist/$archive" $hash "$dist\$archive"
}
$env:RUSTUP_DIST_SERVER = ([Uri]::new($cache)).AbsoluteUri.TrimEnd('/')
try {
    & "$bin\rustup.exe" set auto-self-update disable
    if ($LASTEXITCODE) { throw 'Cannot configure project rustup' }
    & "$bin\rustup.exe" toolchain install "$version-$triple" --profile minimal --component rustfmt,clippy --no-self-update
    if ($LASTEXITCODE) { throw 'Pinned Rust installation failed' }
} finally { $env:RUSTUP_DIST_SERVER=$null }