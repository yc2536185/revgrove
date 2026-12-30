#Requires -Version 7.2
<#
Read-only reconciliation of the local preview evidence. Does not build, tag,
approve an upgrade, access the network or write a release. Requires complete
reports from a single binary and a second, separately built portable bundle.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Bundle,
    [Parameter(Mandatory)][string] $ReplayBundle,
    [Parameter(Mandatory)][string] $CandidateReport,
    [Parameter(Mandatory)][string] $WindowReport,
    [Parameter(Mandatory)][string] $PortableReport,
    [Parameter(Mandatory)][string] $PackageReport,
    [Parameter(Mandatory)][string] $BuildLog,
    [Parameter(Mandatory)][string] $BuildExe,
    [string] $StandaloneRoot,
    [string] $StandaloneLog,
    [string] $SessionReport,
    [string[]] $ReferenceReports,
    [switch] $WithLfs,
    [switch] $WithPrevious,
    [switch] $RequireUtf8,
    [switch] $RequireFullDiff,
    [string] $AdjacentProfileReport,
    [string] $ExplorerReport,
    [string] $ArkeReport,
    [string[]] $CheckoutRuns
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
. "$PSScriptRoot\session-events.ps1"
$root=Split-Path -Parent $PSScriptRoot
if ($RequireFullDiff -and !$ReferenceReports){throw 'Full Diff verification requires two reference reports.'}

function Read-ReleaseJson([string]$FileName) {
    return (Get-Content -Raw -LiteralPath $FileName | ConvertFrom-Json -Depth 80 -AsHashtable)
}
function Get-ReleaseTests([string]$FileName) {
    $text=[IO.File]::ReadAllText((Resolve-Path -LiteralPath $FileName).Path)
    if ($text -match '(?m)^test result: FAILED|^error(\[|:)' -or
        !$text.Contains('Portable path check passed (UTF-8 and UTF-16).')) {
        throw 'Incomplete or failed release build log'
    }
    if ($package.Version -cne '0.3.0') {
        $marker='Release verification passed (locked offline tests, fmt and strict Clippy) SHA256 '
        $records=[regex]::Matches($text,'(?m)^'+[regex]::Escape($marker)+'([0-9A-F]{64})\r?$')
        if ($records.Count -ne 1 -or $records[0].Groups[1].Value -cne $sha) {
            throw 'Inconsistent release digest or missing complete offline test and lint marker'
        }
    }
    $suites=[regex]::Matches($text,'(?m)^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; \d+ measured; (\d+) filtered out;')
    if (!$suites.Count -or $suites.Count -ne [regex]::Matches($text,'(?m)^test result:').Count) {
        throw 'Unexpected test result format'
    }
    $count=0
    foreach ($row in $suites) {
        if ($row.Groups[2].Value -ne '0' -or $row.Groups[3].Value -ne '0') {throw 'Filtered or ignored Rust tests'}
        $count+=[int]$row.Groups[1].Value
    }
    if (!$count) {throw 'Empty test run'}
    $count
}
function Get-ReleaseCaseDigest([string]$FileName,[int]$ExpectedCount) {
    $log=[IO.File]::ReadAllText((Resolve-Path -LiteralPath $FileName).ProviderPath)
    [string[]]$names=@([regex]::Matches($log,'(?m)^test (.+?) \.\.\. ok\r?$') | ForEach-Object {$_.Groups[1].Value})
    if ($names.Count -ne $ExpectedCount) {throw 'Rust case list differs from test result totals'}
    # Preserve multiplicity, even if separate test binaries reuse a name.
    [Array]::Sort($names,[StringComparer]::Ordinal)
    $data=[Text.Encoding]::UTF8.GetBytes(($names -join [char]10)+[char]10)
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data))
}
function Assert-ReleaseDigest([string]$Item,[string]$Actual,[string]$Expected) {
    if ($Actual -cne $Expected) {throw "Digest mismatch for $Item"}
}

function Get-ReleaseSession([string]$Path,[string]$Digest) {
    $record=Read-ReleaseJson $Path
    $folder=Split-Path -Parent (Resolve-Path -LiteralPath $Path).ProviderPath
    $run=Split-Path $folder -Leaf
    if ($run -cnotmatch '^[a-f0-9]{32}$' -or $record.Scenario -cne 'linked-worktree-rotation' -or
        !$record.Passed -or $record.Forced -or $record.ExitCode -ne 0 -or $record.Rounds -lt 1 -or
        $record.Rounds -gt 80 -or $record.Transitions -ne 12*$record.Rounds) {
        throw 'Unsuccessful or inconsistent session stress run'
    }
    Assert-ReleaseDigest 'session stress record' $record.SHA256 $Digest
    Assert-ReleaseDigest 'session stress image' (Get-FileHash -LiteralPath "$folder\revgrove.exe").Hash $Digest
    $inputs=@('tab-next','palette','palette-row-0','history')
    if ($record.Clicks.Count -ne $record.Transitions*$inputs.Count){throw 'Missing session interactions'}
    for($i=0;$i -lt $record.Clicks.Count;$i++){
        if ($record.Clicks[$i] -cne $inputs[$i%$inputs.Count]) {throw 'Out-of-order session interaction'}
    }
    # Keep older process-only reports readable. A switch log, when promised,
    # must cover every visit and agree with the titles and checks from that visit.
    $switchCount=0
    $switchDigest=$null
    if ($record.Contains('ProbeStartUtc')) {
        $file=Join-Path $folder 'switches.ndjson'
        if (!(Test-Path -LiteralPath $file -PathType Leaf)) {throw 'Missing session switch log'}
        $switchDigest=(Get-FileHash -LiteralPath $file).Hash
        $switches=@(Get-Content -LiteralPath $file -Encoding utf8 | ForEach-Object {
            ConvertFrom-Json -InputObject $_ -AsHashtable
        })
        $queries=@($record.Checks | Where-Object { $_ -clike 'unique status entry *' })
        $diffs=@($record.Checks | Where-Object { $_ -clike 'worktree Diff *' })
        if ($switches.Count -ne $record.Transitions -or $queries.Count -ne $switches.Count -or
            $diffs.Count -ne $switches.Count) {throw 'Missing session visit records'}
        $last=0
        for ($i=0; $i -lt $switches.Count; $i++) {
            $visit=$switches[$i]
            $slot=$i%12
            $round=[int][Math]::Floor($i/12)+1
            $origin='^工作树-{0:D2}(?!\d)' -f (($slot+11)%12)
            $target='^工作树-{0:D2}(?!\d)' -f $slot
            if ($visit.Sequence -ne ($i+1) -or $visit.Round -ne $round -or
                $visit.ExpectedSlot -ne $slot -or $visit.ActualSlot -ne $slot -or
                $visit.Step -cne 'complete' -or $visit.TitleBefore -cnotmatch $origin -or
                $visit.ActiveTitle -cnotmatch $target -or $visit.LastTitle -cnotmatch $target -or
                $queries[$i] -cne "unique status entry $round/$slot" -or
                $diffs[$i] -cne "worktree Diff $round/$slot") {throw "Wrong checkout visit $i"}
            foreach ($key in 'StartMs','SendStartMs','SendEndMs','ActiveObservedMs','EndMs') {
                $value=$visit[$key]
                if ($null -eq $value -or ![double]::IsFinite($value) -or $value -lt $last) {
                    throw "Inconsistent switch timestamp $i $key"
                }
                $last=$value
            }
            if ($null -eq $visit.SendDurationMs -or ![double]::IsFinite($visit.SendDurationMs) -or
                [math]::Abs($visit.SendEndMs-$visit.SendStartMs-$visit.SendDurationMs) -gt 0.01) {
                throw "Inconsistent click duration $i"
            }
            $switchCount++
        }
        Assert-ReleaseDigest 'session switch log' (Get-FileHash -LiteralPath $file).Hash $switchDigest
    }
    $events=Get-Content -Raw -LiteralPath "$folder\events.tsv" -Encoding utf8
    $observedTrace=Assert-RgStressEvents "$folder\events.tsv" $record.Transitions
    if ($observedTrace.EventsSHA256 -cne $record.Trace.EventsSHA256) {throw 'Stress trace changed.'}
    $selected=[regex]::Matches($events,'(?m)\tpalette-open-worktree\r?$').Count
    $evictions=[regex]::Matches($events,'(?m)\ttab-evicted\r?$').Count
    $resumes=[regex]::Matches($events,'(?m)\ttab-resumed\r?$').Count
    if ($selected -ne $record.Transitions -or $evictions -lt 1 -or $resumes -lt 1 -or
        $events -match '(?m)\t(write-|error |checkout-unavailable)') {throw 'Missing cache travel, failed lookup or unexpected write'}
    $measure=@(Get-Content -LiteralPath "$folder\process.ndjson" -Encoding utf8 | ForEach-Object {
        ConvertFrom-Json -InputObject $_ -AsHashtable
    })
    if ($measure.Count -ne $record.Rounds -or $record.Measurements.Count -ne ($record.Rounds+1)) {
        throw 'Missing session samples'
    }
    for ($i=0;$i -lt $measure.Count;$i++){
        $row=$measure[$i]
        if ($row.Round -ne ($i+1) -or $row.ElapsedSeconds -le $record.Measurements[$i].ElapsedSeconds) {
            throw 'Invalid session sample order'
        }
        foreach($key in 'Round','ElapsedSeconds','PrivateMiB','WorkingSetMiB','Threads','Handles','CpuSeconds'){
            if ($null -eq $row[$key] -or ![double]::IsFinite($row[$key]) -or $row[$key] -lt 0 -or
                $row[$key] -ne $record.Measurements[$i+1][$key]) {throw "Inconsistent session value $key"}
        }
    }
    [ordered]@{
        Run=$run;SHA256=$Digest;Rounds=$record.Rounds;Transitions=$selected
        Repositories=3;Linked=9;RetainedTabs=3;Evictions=$evictions;Resumes=$resumes
        Checks=$record.Checks.Count;Clicks=$record.Clicks.Count;Forced=$record.Forced
        SwitchesChecked=$switchCount;SwitchLogSha256=$switchDigest
        ReportSha256=(Get-FileHash -LiteralPath $Path).Hash
        Samples=@($measure|ForEach-Object { [ordered]@{
            Round=$_.Round;ElapsedSeconds=$_.ElapsedSeconds;WorkingSetMiB=$_.WorkingSetMiB
            PrivateMiB=$_.PrivateMiB;Handles=$_.Handles;Threads=$_.Threads;CpuSeconds=$_.CpuSeconds
        }})
    }
}

$verify=Join-Path $PSScriptRoot 'verify-package.ps1'
$original=(Resolve-Path -LiteralPath $Bundle).Path
$replay=(Resolve-Path -LiteralPath $ReplayBundle).Path
if ($original -eq $replay) {throw 'Provide two distinct bundles'}
$package=& $verify -Bundle $original -ExpandedRoot (Join-Path (Split-Path $original) 'RevGrove-win-x64')
if ([version]$package.Version -ge [version]'0.4.1' -and (!$WithPrevious -or !$AdjacentProfileReport)) {
    throw 'Use -WithPrevious and -AdjacentProfileReport for the migration and adjacent-version checks.'
}
$second=& $verify -Bundle $replay -ExpandedRoot (Join-Path (Split-Path $replay) 'RevGrove-win-x64') -ExpectedSha256 $package.ZipSha256
$sha=$package.ExeSha256
$explorer=$null
if ([version]$package.Version -ge [version]'0.4.1') {
    if (!$ExplorerReport) {throw 'Pass -ExplorerReport from real Explorer acceptance for the packaged binary.'}
    $explorer=& "$PSScriptRoot\verify-explorer.ps1" -ExplorerReport $ExplorerReport -ExpectedExeSha256 $sha
}
$arke=$null
if ($ArkeReport) {
    $arke=& "$PSScriptRoot\verify-arke.ps1" -Report $ArkeReport -ExpectedExeSha256 $sha
}
Assert-ReleaseDigest 'repeat build' $second.ExeSha256 $sha
Assert-ReleaseDigest 'direct build' (Get-FileHash -LiteralPath $BuildExe).Hash $sha
Assert-ReleaseDigest 'Cargo.lock' (Get-FileHash -LiteralPath "$root\Cargo.lock").Hash $package.CargoLockSha256

$check=Read-ReleaseJson $CandidateReport
$directory=Split-Path $CandidateReport
if ($check.PlanOnly -or !$check.NoUpdate -or !$check.Offline -or !$check.BaselineUnchanged -or
    $check.BaselineChanges.Count -or $check.Error -or $check.Candidates.Count -ne 1) {
    throw 'This check requires a completed offline baseline rehearsal'
}
$candidate=$check.Candidates[0]
if ($candidate.Kind -cne 'GPUI' -or $candidate.Result -cne 'AutomatedChecksPassed' -or $candidate.Changed.Count -or
    $candidate.BuildAndTests -cne 'Passed' -or $candidate.WindowSmoke -cne 'Passed' -or
    $candidate.DiffScenarios -cne 'Passed' -or $candidate.HistoryAndDiffScroll -cne 'Passed') {
    throw 'The isolated desktop checks did not all pass'
}
Assert-ReleaseDigest 'isolated build report' $candidate.ExecutableSha256 $sha
Assert-ReleaseDigest 'isolated executable' (Get-FileHash -LiteralPath "$directory\GPUI\target\release\revgrove.exe").Hash $sha
$tools=Read-ReleaseJson (Join-Path (Split-Path (Split-Path $BuildExe)) 'toolchain.json')
Assert-ReleaseDigest 'build lock' $tools.lockSha256 $package.CargoLockSha256
if (!$tools.remapCargoSources -or !$tools.rustc.StartsWith("rustc $($package.Rust) ") -or
    !$tools.cargo.StartsWith("cargo $($package.Rust) ") -or $candidate.Rust -cne $package.Rust -or
    $check.OriginalGpui.gpui -cne $package.GPUI -or $check.OriginalGpui.gpui_platform -cne $package.GPUI) {
    throw 'Toolchain version or source remapping mismatch'
}
$directTests=Get-ReleaseTests $BuildLog
$isolatedTests=Get-ReleaseTests "$directory\GPUI.log"
if ($isolatedTests -ne $directTests) {throw 'Different test counts across builds'}
$snapshot=Read-ReleaseJson "$directory\snapshot.json"
$expectedScripts=[ordered]@{}
$inputs=@($check.BaselineBefore.Keys)+@('app/build.rs','scripts/env.ps1','scripts/Test-Tools.ps1','scripts/build.ps1','scripts/shaders.ps1')
if ($package.Version -cne '0.3.0') {
    $expectedScripts=& "$PSScriptRoot\window-inputs.ps1"
    $inputs+=@($expectedScripts.Keys)
}
foreach ($folder in 'app/src','crates') {
    $inputs+=@(Get-ChildItem -LiteralPath (Join-Path $root $folder) -File -Filter '*.rs' -Recurse | ForEach-Object {
        [IO.Path]::GetRelativePath($root,$_.FullName).Replace('\','/')
    })
}
$inputs=@($inputs | Sort-Object -Unique)
foreach ($file in $inputs) {
    if (!$snapshot.Contains($file)) {throw "Missing snapshot source $file"}
    Assert-ReleaseDigest $file (Get-FileHash -LiteralPath (Join-Path $root $file)).Hash $snapshot[$file]
}
foreach ($file in $snapshot.Keys) {
    if ($file.EndsWith('.rs') -and $file -cnotin $inputs) {throw "Removed snapshot source $file"}
}
$caseHash=Get-ReleaseCaseDigest $BuildLog $directTests
Assert-ReleaseDigest 'isolated Rust tests' (Get-ReleaseCaseDigest "$directory\GPUI.log" $isolatedTests) $caseHash
$standalone=$null
if ([bool]$StandaloneRoot -ne [bool]$StandaloneLog) {throw 'Specify both the standalone project and its build log'}
if ($StandaloneRoot) {
    $project=(Resolve-Path -LiteralPath $StandaloneRoot).ProviderPath
    $image=Join-Path $project 'target\release\revgrove.exe'
    if ($project -eq $root -or $image -eq (Resolve-Path -LiteralPath $BuildExe).ProviderPath -or
        (Resolve-Path -LiteralPath $BuildLog).ProviderPath -eq (Resolve-Path -LiteralPath $StandaloneLog).ProviderPath){
        throw 'The independent installation must have a separate tree and log'
    }
    $fresh=Read-ReleaseJson (Join-Path $project 'target\toolchain.json')
    $localTools=Join-Path $project '.toolchain'
    foreach($key in 'compiler','cargoExe','linker') {
        $path=(Resolve-Path -LiteralPath $fresh[$key]).ProviderPath
        if (!$path.StartsWith($localTools+'\',[StringComparison]::OrdinalIgnoreCase)) {throw "Non-local tool $key"}
    }
    foreach($key in 'rustc','cargo','fmt','clippy','git','sdk','crt','llvm','shader','lockSha256','remapCargoSources'){
        if ($fresh[$key] -cne $tools[$key]) {throw "Standalone tool mismatch $key"}
    }
    $files=@($inputs | Where-Object { !$_.StartsWith('scripts/') -or $_.EndsWith('.lock.json') })
    $files+=@('scripts/env.ps1','scripts/build.ps1','scripts/shaders.ps1','scripts/Test-Tools.ps1',
        'scripts/initialize-offline.ps1','scripts/setup.ps1','scripts/setup-rust.ps1','scripts/setup-llvm.ps1','scripts/setup-sdk.ps1')
    foreach ($file in $files) {
        if (!$snapshot.Contains($file)){throw "Missing build input $file"}
        Assert-ReleaseDigest $file (Get-FileHash -LiteralPath (Join-Path $project $file)).Hash $snapshot[$file]
    }
    Assert-ReleaseDigest 'standalone build' (Get-FileHash -LiteralPath $image).Hash $sha
    if ((Get-ReleaseTests $StandaloneLog) -ne $directTests){throw 'Missing standalone tests'}
    Assert-ReleaseDigest 'standalone Rust tests' (Get-ReleaseCaseDigest $StandaloneLog $directTests) $caseHash
    $standalone=[ordered]@{PrivateTools=$true;InputsChecked=$files.Count;ExeSha256=$sha;RustTests=$directTests}
}
$portable=Read-ReleaseJson $PortableReport
$refusals=Read-ReleaseJson $PackageReport
Assert-ReleaseDigest 'portable executable' $portable.SHA256 $sha
Assert-ReleaseDigest 'portable ZIP' $portable.Zip $package.ZipSha256
Assert-ReleaseDigest 'package tests' $refusals.Original.ZipSha256 $package.ZipSha256
$expectedRefusals=@('wrong trusted digest','wrong sidecar','missing launcher','case-insensitive duplicate',
    'same-size change','expanded content changed','unlisted expanded file')
if ([version]$package.Version -ge [version]'0.4.1' -or 'missing linked guide' -cin $refusals.Rejected) {
    $expectedRefusals+='missing linked guide'
    if ($refusals.Original.Documentation.Markdown -ne $package.Documentation.Markdown -or
        $refusals.Original.Documentation.LocalLinks -ne $package.Documentation.LocalLinks) {throw 'Inconsistent package documentation checks'}
}
if (!$portable.Passed -or !$refusals.Passed -or $refusals.Rejected.Count -ne $expectedRefusals.Count -or
    ($expectedRefusals | Where-Object { $_ -cnotin $refusals.Rejected })) { throw 'Missing portable or negative package checks' }
$scenarios=@($portable.Tests | Where-Object {$_.Visible -and !$_.Forced} | ForEach-Object {$_.Mode} | Sort-Object -Unique)
if (($scenarios -join ',') -cne 'configured,demo,installed,missing-git') {throw 'Missing portable launch scenario'}

$windowDigest=(Get-FileHash -LiteralPath $WindowReport).Hash
$execution=& "$PSScriptRoot\verify-acceptance.ps1" -ReportPath $WindowReport -ExpectedExeSha256 $sha -RequireFull
if ($execution.ReportSha256 -cne $windowDigest) {throw 'Acceptance receipt changed.'}
$windows=Read-ReleaseJson $WindowReport
if (!$windows.Passed -or $windows.Failed -ne 0 -or $windows.Requested -ne $windows.Completed -or
    $windows.Completed -ne $windows.Results.Count -or $windows.Version -cne $package.Version) {
    throw 'Missing, incomplete or failed Windows acceptance'
}
Assert-ReleaseDigest 'Windows matrix' $windows.SHA256 $sha
if ($expectedScripts.Count) {
    if ($windows.Inputs.Count -ne $expectedScripts.Count) { throw 'Windows test harness input count changed' }
    foreach ($file in $expectedScripts.Keys) {
        Assert-ReleaseDigest $file $windows.Inputs[$file] $expectedScripts[$file]
    }
}
Assert-ReleaseDigest 'tested executable' (Get-FileHash -LiteralPath (Join-Path (Split-Path $WindowReport) 'revgrove.exe')).Hash $sha
# Verify the complete set by name. The legacy branch recognizes v0.3.0
# evidence when the matching source checkout and scripts are used.
$expected=[ordered]@{}
$matrix=@{Legacy=($package.Version -ceq '0.3.0')}
if ($WithLfs) {$matrix.GitWithLfs='enabled'}
if ($WithPrevious) {$matrix.PreviousExe='enabled'}
foreach ($case in & "$PSScriptRoot\window-matrix.ps1" @matrix) {
    if (!$expected.Contains($case.Group)) {$expected[$case.Group]=@()}
    $expected[$case.Group]+=$case.Label
}
$groups=[ordered]@{}
$observed=0
foreach ($group in $expected.Keys) {
    $hits=@($windows.Results | Where-Object {$_.Group -ceq $group -and $_.ExitCode -eq 0})
    $names=@($hits|ForEach-Object {$_.Name})
    if ($names.Count -ne $expected[$group].Count -or ($expected[$group] | Where-Object { $_ -cnotin $names })) {
        throw "Missing or duplicated scenario in $group"
    }
    $groups[$group]=$names.Count
    $observed+=$names.Count
}
if ($observed -ne $windows.Completed) { throw 'Unexpected Windows matrix content' }
$compatibility=$null
if ($AdjacentProfileReport) {
    $compatibility=& "$PSScriptRoot\verify-compatibility.ps1" -WindowReport $WindowReport -Version $package.Version -ExpectedExeSha256 $sha -AdjacentProfileReport $AdjacentProfileReport
}

$utf8Logs=0
foreach ($row in $windows.Results) {
    # Names have been matched against the fixed matrix above.
    $file=Join-Path (Split-Path $WindowReport) ($row.Name+'.log')
    if ($expectedScripts.Count) {
        Assert-ReleaseDigest "$($row.Name) log" (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash $row.LogSHA256
    }
    $utf8=[Text.UTF8Encoding]::new($false,$true)
    $log=[IO.File]::ReadAllText((Resolve-Path -LiteralPath $file).Path,$utf8)
    if ($log.Contains('窗口记录 · UTF-8') -and !$log.Contains([char]0xfffd)) { $utf8Logs++ }
    elseif ($RequireUtf8) { throw "Missing UTF-8 marker or a decoding error in $($row.Name)" }
}

Assert-ReleaseDigest 'Windows report' (Get-FileHash -LiteralPath $WindowReport).Hash $windowDigest
$checkoutEvidence=@()
if ($CheckoutRuns -or [version]$package.Version -ge [version]'0.4.4') {
    if (!$CheckoutRuns) {throw 'Provide -CheckoutRuns with the real Windows branch comparison directories.'}
    $seenTransport=@{}
    $checkoutEvidence=@(foreach ($folder in $CheckoutRuns) {
        $measured=& "$PSScriptRoot\verify-checkout.ps1" -Directory $folder -ExpectedExeSha256 $sha -Full
        if ($measured.Images.Git -cnotmatch '^[0-9A-F]{64}$' -or $measured.DelayPerGitMs -ne 0 -or
            $measured.Transport -cnotin 'Local','LoopbackUNC','RemoteUNC','MappedNetwork' -or
            $seenTransport.ContainsKey($measured.Transport)) {throw 'Invalid or duplicate checkout transport.'}
        if ($seenTransport.Count -and ($measured.Images.Git -cne $gitDigest -or $measured.Images.Original -cne $originalDigest)) {
            throw 'Checkout comparisons use different program versions.'
        }
        $gitDigest=$measured.Images.Git
        $originalDigest=$measured.Images.Original
        $seenTransport[$measured.Transport]=$true
        $measured
    })
    if (!$seenTransport.Local) {throw 'Missing local checkout comparison.'}
}
# Exclude local absolute paths and process logs from the shareable summary.
[pscustomobject][ordered]@{
    Release=$package
    IndependentZipMatches=$true
    BuildInputsChecked=$inputs.Count
    WindowScriptsChecked=$expectedScripts.Count
    WindowLogsChecked=if ($expectedScripts.Count) {$windows.Completed} else {0}
    RustSources=@($inputs | Where-Object { $_.EndsWith('.rs') }).Count
    RustTestsPerBuild=$directTests
    RustTestNamesSha256=$caseHash
    Standalone=$standalone
    Session=if ($SessionReport){Get-ReleaseSession $SessionReport $sha} else {$null}
    ReferenceHistory=if ($ReferenceReports){
        & "$PSScriptRoot\reference-history\verify.ps1" -Reports $ReferenceReports -ExpectedExeSha256 $sha -LockSha256 $package.CargoLockSha256 -FullDiff:$RequireFullDiff
    }else{$null}
    IsolatedRehearsal=$candidate.Result
    BaselineUnchanged=$true
    Platform=$windows.Platform
    Tools=[ordered]@{ Compiler=$tools.rustc; Cargo=$tools.cargo; Git=$tools.git; LLVM=$tools.llvm; SDK=$tools.sdk; CRT=$tools.crt; Shader=$tools.shader }
    WindowsScenarios=$windows.Completed
    Utf8Logs=$utf8Logs
    Groups=$groups
    Execution=$execution
    Cases=@($windows.Results|ForEach-Object { [ordered]@{ Group=$_.Group; Name=$_.Name; Seconds=$_.Seconds; ExitCode=$_.ExitCode
        Disposition=$_.Disposition;Attempts=$_.Attempts;Flaky=$_.Flaky;LogSHA256=$_.LogSHA256 } })
    PortableModes=$scenarios
    Compatibility=$compatibility
    Explorer=$explorer
    Arke=$arke
    Checkout=$checkoutEvidence
    NegativePackageChecks=$refusals.Rejected
}
