#Requires -Version 7.2
[CmdletBinding()]
param(
    [ValidateSet('All','Compiler','Dependencies','GPUI')]
    [string] $Candidate = 'All',
    [Alias('CompilerVersion')][string] $RustVersion,
    [string] $GpuiVersion,
    [string[]] $Dependency = @(),
    [switch] $NoUpdate,
    [switch] $PlanOnly,
    [switch] $Offline,
    [ValidateRange(1,64)][int] $Jobs = 2
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
Set-StrictMode -Version Latest
$sourceRoot = Split-Path -Parent $PSScriptRoot
$toolsRoot = if ($env:REVGROVE_TOOLCHAIN_ROOT) { [IO.Path]::GetFullPath($env:REVGROVE_TOOLCHAIN_ROOT) }
             else { Join-Path $sourceRoot '.toolchain' }
$semver = '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$'
if (!$PlanOnly -and $Candidate -eq 'All') { throw 'Select a single candidate for a real run.' }
if ($NoUpdate -and ($RustVersion -or $GpuiVersion -or $Dependency.Count)) {
    throw '-NoUpdate cannot be combined with a version request.'
}
if (($RustVersion -and ($RustVersion -notmatch $semver -or $Candidate -notin 'Compiler','All')) -or
    ($GpuiVersion -and ($GpuiVersion -notmatch $semver -or $Candidate -notin 'GPUI','All'))) {
    throw 'Use a stable x.y.z version for the selected candidate only.'
}
if (!$PlanOnly -and !$NoUpdate -and
    (($Candidate -eq 'Compiler' -and !$RustVersion) -or ($Candidate -eq 'GPUI' -and !$GpuiVersion))) {
    throw 'Choose an exact -RustVersion or -GpuiVersion. Use -NoUpdate for a baseline rehearsal.'
}
$pins = [ordered]@{}
foreach ($entry in $Dependency) {
    foreach ($pair in $entry.Split(',')) {
        $name, $version = $pair.Trim().Split('=', 2)
        if ($Candidate -notin 'Dependencies','All' -or $name -notmatch '^[a-zA-Z0-9_-]+$' -or
            $name -match '^gpui($|[-_])' -or $version -notmatch $semver -or $pins.Contains($name)) {
            throw "Expected a unique non-GPUI dependency name=x.y.z, got '$pair'."
        }
        $pins[$name] = $version
    }
}

# Snapshot working files directly, including uncommitted and new Rust sources.
# Nothing under .git, .toolchain, .local, .upgrade or a target tree is copied.
function Get-SnapshotPaths([string] $Base) {
    $pending = [Collections.Generic.Stack[string]]::new()
    $pending.Push($Base)
    while ($pending.Count) {
        foreach ($item in Get-ChildItem -Force -LiteralPath $pending.Pop()) {
            $rel = [IO.Path]::GetRelativePath($Base, $item.FullName).Replace('\','/')
            if ($item.PSIsContainer) {
                if ($item.Name -in '.git','.local','.toolchain','.upgrade','target','dist') { continue }
            } elseif ($rel -notmatch '^(rust-toolchain\.toml|(.+/)?Cargo\.(toml|lock)|(app|crates/[\w.-]+)/(build\.rs|(src|tests|examples|benches)/.+\.rs)|scripts/([^/]+\.ps1|[^/]+\.lock\.json|merge-tool-probe\.rs|checkout-delay\.rs|reference-checkout-trace\.cs|AcceptanceWorker\.cs|LocalModelProbe\.cs|WindowProbe\.cs))$') {
                continue
            }
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Refusing to follow a link in the input set ($rel)."
            }
            if ($item.PSIsContainer) { $pending.Push($item.FullName) } else { $rel }
        }
    }
}

function Copy-Snapshot([string] $From, [string] $To, [string[]] $Paths) {
    foreach ($rel in $Paths) {
        $path = Join-Path $To $rel
        $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
        [IO.File]::Copy((Join-Path $From $rel), $path, $false)
    }
}

function Get-Digests([string] $Base, [string[]] $Paths) {
    $result = [ordered]@{}
    foreach ($rel in $Paths) {
        $result[$rel] = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $Base $rel)).Hash
    }
    return $result
}

function Get-ProtectedFiles([string] $Base) {
    $paths = @(Get-SnapshotPaths $Base | Where-Object { $_ -match '(^|/)(Cargo\.(toml|lock)|rust-toolchain\.toml)$|^scripts/[^/]+\.lock\.json$' } | Sort-Object)
    Get-Digests $Base $paths
}

function Get-Changes($Before, $After) {
    foreach ($key in @(@($Before.Keys) + @($After.Keys) | Sort-Object -Unique)) {
        if ($Before[$key] -cne $After[$key]) { $key }
    }
}

function Get-CompilerVersion([string] $Base) {
    $text = [IO.File]::ReadAllText((Join-Path $Base 'rust-toolchain.toml'))
    $channels = [regex]::Matches($text, '(?m)^[ \t]*channel[ \t]*=[ \t]*"([^"]+)"')
    if ($channels.Count -ne 1 -or $channels[0].Groups[1].Value -notmatch $semver) {
        throw 'Expected one exact Rust release in rust-toolchain.toml.'
    }
    return $channels[0].Groups[1].Value
}

function Get-GpuiLock([string] $Base) {
    $lock = [IO.File]::ReadAllText((Join-Path $Base 'Cargo.lock'))
    $packages = [ordered]@{}
    foreach ($pkg in [regex]::Matches($lock, '(?m)^name = "(gpui(?:[-_][^"]+)?)"\r?\nversion = "([^"]+)"')) {
        $key = $pkg.Groups[1].Value
        if ($packages.Contains($key)) { throw "Ambiguous GPUI package in Cargo.lock ($key)." }
        $packages[$key] = $pkg.Groups[2].Value
    }
    foreach ($name in 'gpui','gpui_platform','gpui_platform_windows','gpui_renderer_d3d11') {
        if (!$packages[$name] -or $packages[$name] -ne $packages['gpui']) {
            throw "Inconsistent Windows GPUI package set ($name)."
        }
    }
    return $packages
}

# Edit only a direct dependency's version on a supported single-line entry.
# Fail closed for aliases, workspace inheritance and other unfamiliar forms.
function Set-DirectPin([string] $Base, [string[]] $Manifests, [string] $Name, [string] $Version) {
    $pattern = '(?m)^([ \t]*' + [regex]::Escape($Name) + '[ \t]*=[ \t]*(?:\{[^}\r\n]*?\bversion[ \t]*=[ \t]*)?")([^"]+)(")'
    $found = 0
    foreach ($rel in $Manifests) {
        $file = Join-Path $Base $rel
        $text = [IO.File]::ReadAllText($file)
        $entries = [regex]::Matches($text, $pattern)
        if (!$entries.Count) { continue }
        foreach ($item in $entries) {
            $sections = [regex]::Matches($text.Substring(0,$item.Index), '(?m)^\[([^\]]+)\]')
            if (!$sections.Count -or $sections[-1].Groups[1].Value -notmatch '(^|\.)(dev-|build-)?dependencies$') {
                throw "Unsupported dependency form in $rel ($Name)."
            }
            $old = $item.Groups[2].Value.TrimStart('=')
            if ($old -match $semver -and [version]$old -gt [version]$Version) {
                throw "Downgrade refused for $Name ($old to $Version)."
            }
            $found++
        }
        $changed = [regex]::Replace($text, $pattern, {
            param($entry)
            $entry.Groups[1].Value + '=' + $Version + $entry.Groups[3].Value
        })
        [IO.File]::WriteAllText($file, $changed)
    }
    if (!$found) { throw "No supported direct dependency entry found for '$Name'." }
}

function Invoke-Logged([string] $Program, [string[]] $Arguments, [string] $Log) {
    Add-Content -LiteralPath $Log -Value ('> ' + $Program + ' ' + ($Arguments -join ' '))
    & $Program @Arguments 2>&1 | Tee-Object -FilePath $Log -Append | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$Program failed ($LASTEXITCODE). See $Log." }
}

function Save-Delta([string] $Directory, [string] $Kind, [string[]] $Changed) {
    $path = Join-Path $Directory "$Kind.patch"
    [IO.File]::WriteAllText($path, '')
    if (!$Changed.Count) { return }
    $git = Join-Path $toolsRoot 'git\cmd\git.exe'
    if ($PlanOnly -and !(Test-Path -LiteralPath $git)) { $git = 'git.exe' }
    Push-Location -LiteralPath $Directory
    try {
        foreach ($file in $Changed) {
            $old = if (Test-Path -LiteralPath "base/$file") { "base/$file" } else { '/dev/null' }
            $new = if (Test-Path -LiteralPath "$Kind/$file") { "$Kind/$file" } else { '/dev/null' }
            $diff = & $git --no-pager -c core.autocrlf=false -c core.fsmonitor=false diff --no-index --no-ext-diff --no-textconv --no-color -- $old $new
            if ($LASTEXITCODE -gt 1) { throw "Unable to create comparison for $file." }
            $diff | Add-Content -LiteralPath $path -Encoding utf8NoBOM
        }
    } finally { Pop-Location }
}

function Invoke-IsolatedChecks([string] $Base, $Record, [string[]] $Changeset, $ExpectedGpui) {
    $oldEnv = [Environment]::GetEnvironmentVariables('Process')
    $log = Join-Path (Split-Path $Base) ($Record.Kind + '.log')
    Push-Location -LiteralPath $Base
    try {
        $env:REVGROVE_TOOLCHAIN_ROOT = $toolsRoot
        $env:RUSTUP_HOME = Join-Path $toolsRoot 'rustup'
        $env:CARGO_HOME = Join-Path $toolsRoot 'cargo'
        $env:RUSTUP_AUTO_INSTALL = '0'
        $env:RUSTUP_NO_UPDATE_CHECK = '1'
        foreach ($name in 'RUSTUP_TOOLCHAIN','RUSTC','RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER',
                          'GPUI_SHADERS_DIR','GPUI_FXC_PATH','CARGO_BUILD_BUILD_DIR','CARGO_BUILD_TARGET_DIR') {
            [Environment]::SetEnvironmentVariable($name, [NullString]::Value, 'Process')
        }
        $env:REVGROVE_OUTPUT_ROOT = Join-Path $Base 'target'
        $env:CARGO_TARGET_DIR = $env:REVGROVE_OUTPUT_ROOT
        if ($Offline) { $env:CARGO_NET_OFFLINE = 'true' }
        $rust = $Record.Rust
        $compiler = Join-Path $env:RUSTUP_HOME "toolchains\$rust-x86_64-pc-windows-msvc\bin\rustc.exe"
        $rustup = Join-Path $env:CARGO_HOME 'bin\rustup.exe'
        if (!(Test-Path -LiteralPath $compiler -PathType Leaf)) {
            if ($Offline -or $NoUpdate -or $Record.Kind -ne 'Compiler') {
                throw "Required private compiler not installed ($compiler)."
            }
            Invoke-Logged $rustup @('toolchain','install',$rust,'--profile','minimal','-c','rustfmt,clippy','--no-self-update') $log
        }
        if (!(Test-Path -LiteralPath $compiler -PathType Leaf)) { throw "Missing $compiler." }
        # Keep env.ps1's local variables out of this script's own scope.
        & { . (Join-Path $Base 'scripts\env.ps1') }
        if ($Offline) { $env:CARGO_NET_OFFLINE = 'true' }
        if ($env:CARGO_TARGET_DIR -ne (Join-Path $Base 'target')) { throw 'Refusing a shared build target.' }
        foreach ($program in 'rustc.exe','cargo.exe') {
            $resolved = (Get-Command $program -CommandType Application | Select-Object -First 1).Source
            if (!$resolved.StartsWith($toolsRoot.TrimEnd('\','/') + '\', [StringComparison]::OrdinalIgnoreCase)) {
                throw "Refusing to use an external $program."
            }
        }
        if ($env:CARGO_HOME -ne (Join-Path $toolsRoot 'cargo') -or $env:RUSTUP_HOME -ne (Join-Path $toolsRoot 'rustup')) {
            throw 'env.ps1 did not select the requested private toolchain.'
        }
        $actual = & rustc.exe --version
        if ($LASTEXITCODE -or !$actual.StartsWith("rustc $rust ")) { throw "Unexpected compiler ($actual)." }
        $Record.CompilerOutput = $actual
        $actual | Set-Content -LiteralPath $log -Encoding utf8NoBOM
        Invoke-Logged 'cargo.exe' @('--version') $log

        $prepared = Get-ProtectedFiles $Base
        if ($Changeset.Count) {
            Invoke-Logged 'cargo.exe' $Changeset $log
        }
        $resolved = Get-ProtectedFiles $Base
        $drift = @(Get-Changes $prepared $resolved | Where-Object { !$Changeset.Count -or $_ -ne 'Cargo.lock' })
        if ($drift.Count) { throw "Unexpected resolver changes ($drift)." }
        $lockedGpui = Get-GpuiLock $Base
        if ($Record.Kind -eq 'GPUI' -and !$NoUpdate) {
            if ($lockedGpui['gpui'] -ne $GpuiVersion) { throw 'GPUI lock does not match the requested release.' }
        } elseif (@(Get-Changes $ExpectedGpui $lockedGpui).Count) {
            throw 'GPUI family changed during an unrelated candidate. Use narrower dependency pins.'
        }
        $Record.GpuiAfter = $lockedGpui
        $pwsh = Join-Path $PSHOME 'pwsh.exe'
        $flags = @('-NoProfile','-NonInteractive','-File')
        $build = $flags + @('scripts\build.ps1','-Test','-Lint','-Jobs',"$Jobs")
        if ($Offline) { $build += '-Offline' }
        Invoke-Logged $pwsh $build $log
        $exe = Join-Path $Base 'target\release\revgrove.exe'
        $Record.ExecutableSha256 = (Get-FileHash -LiteralPath $exe).Hash
        $Record.BuildAndTests = 'Passed'
        if ($Record.Kind -eq 'GPUI') {
            $Record.WindowSmoke = 'Failed'
            Invoke-Logged $pwsh ($flags + @('scripts\ui-smoke.ps1','-RustExe',$exe,'-LongPath','-CommitMessage')) $log
            $Record.WindowSmoke = 'Passed'
            $Record.DiffScenarios='Failed'
            Invoke-Logged $pwsh ($flags + @('scripts\windows-acceptance.ps1','-RustExe',$exe,'-Suite','Diff')) $log
            $Record.DiffScenarios='Passed'
            $Record.HistoryAndDiffScroll = 'Failed'
            Invoke-Logged $pwsh ($flags + @('scripts\ui-stress.ps1','-RustExe',$exe,'-Cycles','1')) $log
            $Record.HistoryAndDiffScroll = 'Passed'
        }
        if (@(Get-Changes $resolved (Get-ProtectedFiles $Base)).Count) {
            throw 'Compiler pin, manifests or lockfiles changed during the locked build or tests.'
        }
    } finally {
        Pop-Location
        foreach ($key in [Environment]::GetEnvironmentVariables('Process').Keys) {
            if (!$oldEnv.Contains($key)) { [Environment]::SetEnvironmentVariable($key, [NullString]::Value, 'Process') }
        }
        foreach ($key in $oldEnv.Keys) {
            if ([Environment]::GetEnvironmentVariable($key, 'Process') -cne $oldEnv[$key]) {
                [Environment]::SetEnvironmentVariable($key, $oldEnv[$key], 'Process')
            }
        }
    }
}

$upgrade = Join-Path $sourceRoot '.upgrade'
if (([IO.Directory]::CreateDirectory($upgrade).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'The .upgrade output folder must not be a junction or symlink.'
}
$run = Join-Path $upgrade ((Get-Date -Format 'yyMMdd-HHmmss-') + [guid]::NewGuid().ToString('N').Substring(0,8))
$null = New-Item -ItemType Directory -Path $run
Write-Host "Upgrade evidence $run"
$reference = Join-Path $run 'base'
$summary = [ordered]@{
    StartedUtc = [datetime]::UtcNow.ToString('o')
    Source = $sourceRoot
    ToolchainRoot = $toolsRoot
    PlanOnly = [bool]$PlanOnly
    Offline = [bool]$Offline
    NoUpdate = [bool]$NoUpdate
    Candidates = @()
    BaselineUnchanged = $false
    Approval = 'NotApproved'
    Error = $null
}
$before = Get-ProtectedFiles $sourceRoot
try {
    $files = @(Get-SnapshotPaths $sourceRoot | Sort-Object)
    foreach ($file in 'rust-toolchain.toml','Cargo.toml','Cargo.lock','app/Cargo.toml',
                      'scripts/env.ps1','scripts/build.ps1','scripts/ui-smoke.ps1',
                      'scripts/ui-stress.ps1','scripts/diff-smoke.ps1','scripts/windows-acceptance.ps1','scripts/acceptance-child.ps1','scripts/window-matrix.ps1','scripts/AcceptanceWorker.cs','scripts/WindowProbe.cs') {
        if ($file -notin $files) { throw "Missing snapshot input ($file)." }
    }
    $digests = Get-Digests $sourceRoot $files
    # Reconcile the launcher's entire input set before starting a build.
    # Do not relax the snapshot allowlist or follow extra paths from it.
    $windowInputs = & (Join-Path $sourceRoot 'scripts/window-inputs.ps1')
    foreach ($key in $windowInputs.Keys) {
        if (!$digests.Contains($key) -or $digests[$key] -cne $windowInputs[$key]) {
            throw "Window input missing from upgrade snapshot or changed ($key)."
        }
    }
    $digests | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $run 'snapshot.json') -Encoding utf8NoBOM
    Copy-Snapshot $sourceRoot $reference $files
    if (@(Get-Changes $digests (Get-Digests $reference $files)).Count) { throw 'Snapshot source changed while copying.' }
    if (@(Get-Changes $before (Get-ProtectedFiles $reference)).Count) { throw 'Manifest changed before snapshot.' }
    $originalRust = Get-CompilerVersion $reference
    $summary.OriginalRust = $originalRust
    $summary.OriginalGpui = Get-GpuiLock $reference
    $manifests = @($before.Keys | Where-Object { $_ -match '(^|/)Cargo\.toml$' })
    $kinds = if ($Candidate -eq 'All') { 'Compiler','Dependencies','GPUI' } else { $Candidate }

    foreach ($kind in $kinds) {
        $work = Join-Path $run $kind
        $record = [ordered]@{
            Kind = $kind
            Rust = $originalRust
            BuildAndTests = 'NotRun'
            WindowSmoke = 'NotRun'
            DiffScenarios = 'NotRun'
            HistoryAndDiffScroll = 'NotRun'
            ManualReview = @('Windows D3D11 and DPI','Chinese IME','Unified and split Diff','Explicit baseline approval')
            Result = 'Failed'
            Changed = @()
            Patch = "$kind.patch"
        }
        $summary.Candidates += $record
        Copy-Snapshot $reference $work $files
        try {
            $update = @()
            if (!$NoUpdate) {
                switch ($kind) {
                    'Compiler' {
                        if ($RustVersion) {
                            if ([version]$RustVersion -le [version]$originalRust) { throw 'Use a newer Rust release or -NoUpdate.' }
                            $file = Join-Path $work 'rust-toolchain.toml'
                            $text = [IO.File]::ReadAllText($file)
                            $text = $text -creplace '(?m)^([ \t]*channel[ \t]*=[ \t]*")[^"]+(")', ('${1}' + $RustVersion + '${2}')
                            [IO.File]::WriteAllText($file, $text)
                            $record.Rust = Get-CompilerVersion $work
                            if ($record.Rust -ne $RustVersion) { throw 'Failed to select the candidate compiler.' }
                        } else { $record.Request = 'Supply -RustVersion' }
                    }
                    'Dependencies' {
                        $update = @('update')
                        foreach ($key in $pins.Keys) {
                            Set-DirectPin $work $manifests $key $pins[$key]
                            $update += @('-p',$key)
                        }
                    }
                    'GPUI' {
                        if ($GpuiVersion) {
                            if ([version]$GpuiVersion -le [version]$summary.OriginalGpui['gpui']) { throw 'Use a newer GPUI release or -NoUpdate.' }
                            foreach ($name in 'gpui','gpui_platform') { Set-DirectPin $work @('app/Cargo.toml') $name $GpuiVersion }
                            $record.Request = $GpuiVersion
                        } else { $record.Request = 'Supply -GpuiVersion' }
                        $update = @('update','-p','gpui','-p','gpui_platform')
                    }
                }
            }
            if ($Offline -and $update.Count) { $update += '--offline' }
            $record.CargoUpdateArguments = $update
            if ($PlanOnly) {
                $record.Result = 'Planned'
            } else {
                Invoke-IsolatedChecks $work $record $update $summary.OriginalGpui
                $record.Result = 'AutomatedChecksPassed'
            }
        } finally {
            $after = Get-ProtectedFiles $work
            $record.ProtectedFiles = $after
            $record.Changed = @(Get-Changes $before $after)
            Save-Delta $run $kind $record.Changed
            if (($NoUpdate -and $record.Changed.Count) -or
                ($kind -eq 'Compiler' -and @($record.Changed | Where-Object { $_ -ne 'rust-toolchain.toml' }).Count) -or
                ($kind -ne 'Compiler' -and 'rust-toolchain.toml' -in $record.Changed)) {
                $record.Result = 'Failed'
                throw "Unexpected changes for $kind."
            }
        }
    }
} catch {
    $summary.Error = $_.Exception.Message
} finally {
    $summary.BaselineBefore = $before
    try {
        $summary.BaselineAfter = Get-ProtectedFiles $sourceRoot
        $summary.BaselineChanges = @(Get-Changes $before $summary.BaselineAfter)
        $summary.BaselineUnchanged = $summary.BaselineChanges.Count -eq 0
    } catch { $summary.IntegrityError = $_.Exception.Message }
    $summary.FinishedUtc = [datetime]::UtcNow.ToString('o')
    $summary | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $run 'report.json') -Encoding utf8NoBOM
    $summary.Candidates | ForEach-Object {
        Write-Host "$($_.Kind) $($_.Result)  [$($_.Changed -join ', ')]"
    }
}
if (!$summary.BaselineUnchanged) { throw "Baseline changed or could not be verified. Inspect $run\report.json." }
if ($summary.Error) { throw $summary.Error }
Write-Host 'Baseline integrity verified. No candidate has been approved or applied.'
