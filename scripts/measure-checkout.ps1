#Requires -Version 7.2
# All writes are scoped to newly allocated fixtures. Never accept an
# existing working tree as a checkout target. Keep raw traces for review.
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string]$PreviousExe,
    [string]$OriginalExe='SourceGit.exe',
    [string]$GitExe,
    [string]$ScratchParent=[IO.Path]::GetTempPath(),
    [ValidateSet('Original','Previous','Rust','Git')]
    [string[]]$Variant=@('Original','Previous','Rust','Git'),
    [ValidateSet('Identical','Small','Bulk','Deep','CRLF','Large','Untracked','Dirty','Blocked','Occupied')]
    [string[]]$Scenario=@('Identical','Small','Bulk','Deep','CRLF','Large','Untracked','Dirty','Blocked','Occupied'),
    [ValidateRange(1,40)][int]$Rounds=6,
    [ValidateRange(0,250)][int]$GitDelayMs=0,
    [string]$ExpectedExeSha256
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or ![Environment]::Is64BitProcess) {throw 'Windows x64 required.'}
. "$PSScriptRoot\release-baselines.ps1"
. "$PSScriptRoot\checkout-fixture.ps1"
. "$PSScriptRoot\checkout-benchmark-window.ps1"
. "$PSScriptRoot\acceptance-proof.ps1"
# checkout-direct-smoke runs the single-client correctness subset inside
# the runner's existing lease. Comparisons have their own exclusive lane.
$lane=if ($Variant.Count -gt 1) {Enter-RgDesktopLane}
try {
if (!('RevGroveProbe' -as [type])) {Add-Type -Path "$PSScriptRoot\WindowProbe.cs"}
$root=Split-Path $PSScriptRoot
$tools=if ($env:REVGROVE_TOOLCHAIN_ROOT) {$env:REVGROVE_TOOLCHAIN_ROOT} else {Join-Path $root '.toolchain'}
if (!$GitExe) {$GitExe=Join-Path $tools 'git\cmd\git.exe'}
$git=(Resolve-Path -LiteralPath $GitExe).ProviderPath
$images=[ordered]@{Git=$git}
if ($Variant -contains 'Rust') {
    $images.Rust=(Resolve-Path -LiteralPath $RustExe).ProviderPath
    $workspaceVersion=@(Get-Content -LiteralPath "$root\Cargo.toml" | Select-String '^version\s*=\s*"(\d+\.\d+\.\d+)"\s*$')
    if ($workspaceVersion.Count -ne 1 -or
        (Get-Item -LiteralPath $images.Rust).VersionInfo.ProductVersion -cne $workspaceVersion[0].Matches[0].Groups[1].Value) {
        throw 'Expected the application version declared by this workspace.'
    }
    if ($ExpectedExeSha256 -and (Get-FileHash -LiteralPath $images.Rust).Hash -cne $ExpectedExeSha256) {throw 'Unexpected current executable.'}
}
if ($Variant -contains 'Previous') {
    # The historical control must still show a confirmation even on a
    # clean switch. The adjacent release is tested by profile-compat-smoke.
    if (!$PreviousExe) {throw 'Supply the verified v0.4.3 checkout control via -PreviousExe.'}
    $images.Previous=(Resolve-Path -LiteralPath $PreviousExe).ProviderPath
    $null=Assert-SgReleaseImage $images.Previous '0.4.3'
}
if ($Variant -contains 'Original') {
    $images.Original=(Resolve-Path -LiteralPath $OriginalExe).ProviderPath
    if (!(Get-Item -LiteralPath $images.Original).VersionInfo.ProductVersion.StartsWith('2026.26+50d7101d461be04c6871f8fbe9a2ed53c7633689')) {
        throw 'Expected the official v2026.26 Windows executable.'
    }
}
if (@($Variant |Sort-Object -Unique).Count -ne $Variant.Count -or
    @($Scenario|Sort-Object -Unique).Count -ne $Scenario.Count -or !$Scenario.Count -or !$Variant.Count) {throw 'Expected distinct cases.'}
$parent=(Resolve-Path -LiteralPath $ScratchParent).ProviderPath
if (![IO.Directory]::Exists($parent)) {throw 'Scratch parent missing.'}
$id=[guid]::NewGuid().ToString('N')
$out=Join-Path $root ".local\checkout-benchmark\$id"
$baseDir=Get-CheckoutScratchRoot -Parent $parent -Id $id -Scenario $Scenario
$null=New-Item -ItemType Directory -Path $out,$baseDir
Write-Host "Artifacts $out"
$transport=if ($parent.StartsWith('\\')) {
    if (($parent -split '\\')[2] -in 'localhost','127.0.0.1',$env:COMPUTERNAME) {'LoopbackUNC'} else {'RemoteUNC'}
} elseif ([IO.DriveInfo]::new([IO.Path]::GetPathRoot($parent)).DriveType -eq 'Network') {'MappedNetwork'} else {'Local'}
$hashes=[ordered]@{}
foreach ($key in $images.Keys) {$hashes[$key]=(Get-FileHash -LiteralPath $images[$key]).Hash}
$inputs=Get-CheckoutInputs
$manifest=[ordered]@{Id=$id;Inputs=$inputs;Images=$hashes;Transport=$transport;DelayPerGitMs=$GitDelayMs
    GitVersion=(& $git --version);Rounds=$Rounds;Variants=$Variant;Scenarios=$Scenario;Evidence=[ordered]@{};Passed=$false}
function Save-CheckoutManifest {
    $manifest|ConvertTo-Json -Depth 10|Set-Content -LiteralPath "$out\run.json" -Encoding utf8NoBOM
}
Save-CheckoutManifest
if ($GitDelayMs) {
    # A latency proxy for the process boundary only. It does not emulate SMB.
    $proxy=Join-Path $out 'git.exe'
    $envBefore=[Environment]::GetEnvironmentVariables('Process')
    try {
        . "$PSScriptRoot\env.ps1"
        $env:REVGROVE_BENCH_REAL_GIT=$git
        $env:REVGROVE_BENCH_DELAY="$GitDelayMs"
        & rustc.exe --edition 2024 "$PSScriptRoot\checkout-delay.rs" -C "linker=$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER" -o $proxy
        if ($LASTEXITCODE) {throw 'Failed to build the isolated delay executable.'}
    } finally {
        $changes=[Environment]::GetEnvironmentVariables('Process')
        foreach ($k in $changes.Keys) {
            if (!$envBefore.ContainsKey($k)) {[Environment]::SetEnvironmentVariable($k,$null,'Process')}
        }
        foreach ($k in $envBefore.Keys) {
            if ($changes[$k] -cne $envBefore[$k]) {[Environment]::SetEnvironmentVariable($k,$envBefore[$k],'Process')}
        }
    }
    $manifest.DelayProxySha256=(Get-FileHash -LiteralPath $proxy).Hash
}
function Get-BenchUtc($Value) {
    if ($null -eq $Value -or "$Value" -eq '') {return $null}
    if ($Value -is [DateTimeOffset]) {return $Value.UtcDateTime}
    if ($Value -is [DateTime]) {return $Value.ToUniversalTime()}
    [DateTimeOffset]::Parse($Value,[Globalization.CultureInfo]::InvariantCulture).UtcDateTime
}
function Get-BenchMs($First,$Last) {
    if ($null -ne $First -and $null -ne $Last) {[math]::Round(($Last-$First).TotalMilliseconds,3)}
}
function Add-CheckoutObservation($Row) {
    if ($Row.Round -ne $observed.Count+1 -or $Row.Result -cne $test.Expected -or
        $Row.From -cne @('B','A')[$Row.Round%2] -or $Row.To -cne @('A','B')[$Row.Round%2]) {throw 'Unexpected transition.'}
    $destination=if ($Row.Result -ceq 'Success') {$Row.To} else {$Row.From}
    $state=Assert-CheckoutState $test $destination
    $ticks=[ordered]@{}
    foreach ($field in 'TriggerUtc','CanConfirmUtc','ConfirmUtc','GitStartUtc','GitExitUtc','ReadyUtc') {
        $ticks[$field]=Get-BenchUtc $Row.$field
    }
    $begin=$ticks.TriggerUtc
    $end=$ticks.ReadyUtc
    $wait=Get-BenchMs $ticks.CanConfirmUtc $ticks.ConfirmUtc
    $wall=Get-BenchMs $begin $end
    $data=[ordered]@{
        Scenario=$case;Variant=$platform;Round=$Row.Round;First=($Row.Round -eq 1)
        Changed=$test.Changed;Result=$Row.Result;From=$Row.From;To=$Row.To;State=$state;Before=$observed.Before
        TriggerToConfirmableMs=Get-BenchMs $begin $ticks.CanConfirmUtc
        ConfirmationWaitMs=$wait
        ConfirmToGitExitMs=Get-BenchMs $ticks.ConfirmUtc $ticks.GitExitUtc
        TriggerToGitMs=Get-BenchMs $begin $ticks.GitStartUtc
        GitMs=Get-BenchMs $ticks.GitStartUtc $ticks.GitExitUtc
        GitToReadyMs=Get-BenchMs $ticks.GitExitUtc $end
        TotalMs=$wall;ActiveMs=[math]::Round($wall-[double]$wait,3)
        Details=$Row
    }
    if ($data.ActiveMs -le 0 -or ($Row.Result -ceq 'Success' -and !$ticks.GitExitUtc)) {throw 'Missing Git or window time.'}
    $observed.Count++
    $observed.Before=$state
    $data|ConvertTo-Json -Compress -Depth 12|Add-Content -LiteralPath "$out\rounds.jsonl" -Encoding utf8NoBOM
    Write-Host "$case $platform $($Row.Round)/$iterations $($Row.Result) $($data.ActiveMs) ms"
}
function Invoke-BareCheckout {
    $trace=Join-Path $test.Output 'trace.jsonl'
    for ($n=1;$n -le $iterations;$n++) {
        $from,$to=if ($n%2) {'A','B'} else {'B','A'}
        $beginTime=[datetime]::UtcNow
        $result=Invoke-FixtureGit $test @('switch','--no-guess','--no-overwrite-ignore','--no-recurse-submodules','--',$to) $trace -AllowFailure
        $endTime=[datetime]::UtcNow
        if (($test.Expected -eq 'Success') -ne ($result.Exit -eq 0)) {throw "Unexpected git switch result $($result.Error)"}
        if (($test.Expected -eq 'Blocked' -and $result.Error -notmatch 'would be overwritten by checkout') -or
            ($test.Expected -eq 'Occupied' -and $result.Error -notmatch 'already (used by worktree|checked out)')) {
            throw 'Unexpected refusal reason from bare Git.'
        }
        $timing=Get-CheckoutTrace $trace $beginTime $endTime $to
        if (!$timing.Exit -or $timing.Code -ne $result.Exit) {throw 'Git switch result missing in Trace2.'}
        Add-CheckoutObservation ([pscustomobject]@{Round=$n;From=$from;To=$to;Result=$test.Expected
            TriggerUtc=$beginTime;ReadyUtc=$endTime;CanConfirmUtc=$null;ConfirmUtc=$null
            GitStartUtc=$timing.Start;GitExitUtc=$timing.Exit;GitCommands=$timing.Commands;GitExitCode=$timing.Code})
    }
}
$sequence=0
foreach ($case in $Scenario) {
    $iterations=if ($case -in 'Blocked','Occupied') {1} else {$Rounds}
    # Rotate order across workloads. Each client gets fresh, equivalent commits.
    for ($idx=0;$idx -lt $Variant.Count;$idx++) {
        $platform=$Variant[($idx+$sequence)%$Variant.Count]
        $folder=Join-Path $out "$case-$platform"
        $null=New-Item -ItemType Directory -Path $folder
        $test=New-CheckoutFixture $baseDir $folder $git $case
        $observed=@{Count=0;Before=(Assert-CheckoutState $test A)}
        $test.Repository|Set-Content -LiteralPath "$folder\fixture.txt" -Encoding utf8NoBOM
        if ($GitDelayMs) {$test.Git=$proxy}
        switch ($platform) {
            'Git' {Invoke-BareCheckout}
            'Original' {
                & "$PSScriptRoot\reference-checkout.ps1" -Repository $test.Repository -OriginalExe $images.Original -GitExe $test.Git -OutputDirectory $folder -Rounds $iterations -Expected $test.Expected -AfterRound {param($observation) Add-CheckoutObservation $observation} |Out-Null
            }
            default {Invoke-RustCheckoutBench $test $images[$platform] $iterations {param($observation) Add-CheckoutObservation $observation} ($platform -eq 'Rust')}
        }
        if ($observed.Count -ne $iterations) {throw "Missing $case $platform observation."}
        # A read-only diff helper can finish writing Trace2 after its window
        # exits. This wait follows the state checks and is outside the timer.
        foreach ($file in Get-CheckoutEvidenceNames $platform) {
            $path=Join-Path $folder $file
            $digest=Get-ClosedTraceDigest $path
            $manifest.Evidence["$case-$platform/$file"]=$digest
        }
        if ((Get-FileHash -LiteralPath $images[$platform]).Hash -cne $hashes[$platform]) {throw 'Image changed during comparison.'}
    }
    $sequence++
}
$manifest.RoundsSha256=(Get-FileHash -LiteralPath "$out\rounds.jsonl").Hash
$manifest.Passed=$true
Save-CheckoutManifest
& "$PSScriptRoot\verify-checkout.ps1" -Directory $out
} finally {Exit-RgDesktopLane $lane}
