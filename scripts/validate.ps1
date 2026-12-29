#Requires -Version 7.2
# Developer and integration plans are intentionally distinct from release verification.
[CmdletBinding()]
param(
    [ValidateSet('L1','L2','L3')][string]$Level='L1',
    [ValidateSet('Plan','Snapshot','Run','Resume','Verify')][string]$Action='Plan',
    [string[]]$Changed=@(),
    [string]$Since,
    [string]$Snapshot,
    [ValidateSet('Primary','Independent','GPUI','Windows')][string]$Phase='Primary',
    [string]$RustExe,
    [string]$PreviousExe,
    [string]$GitWithLfs,
    [string]$ReferenceRepo=(Join-Path $PSScriptRoot '..\..\SourceGit'),
    [string]$RunId,
    [string]$EvidencePath,
    [switch]$RetryFailed,
    [switch]$Fresh,
    [switch]$FailFast,
    [ValidateRange(1,3)][int]$Jobs=1,
    [ValidateRange(1,9999)][int]$StopAfter=9999
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$root=Split-Path $PSScriptRoot
$python=(Get-Command python.exe -CommandType Application|Select-Object -First 1).Source
$priorEnv=[Environment]::GetEnvironmentVariables('Process')
$PSNativeCommandUseErrorActionPreference=$true
$artifacts=Join-Path $root ('.local\validation\'+[guid]::NewGuid().ToString('N'))
$startingLocation=$PWD.Path
$report=$null
function Get-SourcePlan([string[]]$Arguments) {
    $json=& $python "$PSScriptRoot\validation-plan.py" @Arguments
    if ($LASTEXITCODE) {throw 'Planning failed.'}
    $json|ConvertFrom-Json -AsHashtable -Depth 32
}
function Resolve-Selection($Plan) {
    $all=@(& "$PSScriptRoot\window-matrix.ps1" -GitWithLfs enabled -PreviousExe enabled)
    $labels=@($Plan.Windows)
    foreach ($file in $Plan.SmokeScripts) {
        $matchesForScript=@($all|Where-Object {(Split-Path $_.Script -Leaf) -ceq $file})
        if (!$matchesForScript.Count) {
            $Plan.Full=$true
            $Plan.Reasons+=@("Unmapped smoke input $file")
            $Plan.Rust=@(@{Package='workspace';Target='all'})
        }
        $labels+=@($matchesForScript|ForEach-Object Label)
    }
    if ($Plan.Full) {$labels=@($all.Label)}
    foreach ($item in @($labels)) {
        if ($item -cnotin $all.Label) {throw "Missing registered scenario $item"}
        $base=$item -creplace '-readonly$',''
        foreach ($other in $base,"$base-readonly") {if ($other -cin $all.Label) {$labels+=@($other)}}
    }
    $Plan.Windows=@($all|Where-Object {$_.Label -cin $labels}|ForEach-Object Label)
    if ($Level -eq 'L1') {$Plan.Windows=@()}
    $Plan.ReleaseEligible=$false
    if ($Level -eq 'L3') {
        $Plan.Required=@('clean offline Release','separate offline replay','isolated GPUI',
            'full Windows proof','portable modes','negative packages','migration and upgrade',
            'session stress','two full reference replays','Explorer and Arke','local and remote checkout')
    }
}
function Assert-Snapshot {
    if (!$Snapshot) {throw 'Specify a frozen -Snapshot for L3.'}
    $now=Get-SourcePlan @('--level','L3','--check',$Snapshot)
    if ($now.Digest -cne $plan.Digest) {throw 'Candidate changed during validation.'}
}
function Invoke-Tracked([string]$Label,[scriptblock]$Command) {
    $path=Join-Path $artifacts "$Label.log"
    $start=[Diagnostics.Stopwatch]::StartNew()
    $row=[ordered]@{Step=$Label;Passed=$false;Log=$Label+'.log';Milliseconds=0}
    $report.Steps+=@($row)
    try {
        & $Command *>&1 |Tee-Object -FilePath $path|ForEach-Object {Write-Host $_}
        $row.Passed=$true
    } finally {
        $row.Milliseconds=$start.ElapsedMilliseconds
        if(Test-Path -LiteralPath $path){$row.LogSHA256=(Get-FileHash -LiteralPath $path).Hash}
        Save-Validation
    }
}
function Save-Validation {
    $tmp=Join-Path $artifacts 'result.tmp'
    $report|ConvertTo-Json -Depth 20|Set-Content -LiteralPath $tmp -Encoding utf8NoBOM
    [IO.File]::Move($tmp,(Join-Path $artifacts 'result.json'),$true)
}
function Invoke-CargoStep([string]$Step,[string[]]$Flags) {
    Invoke-Tracked $Step {
        & "$env:CARGO_HOME\bin\cargo.exe" @Flags
        if ($LASTEXITCODE) {throw "Cargo failed at $Step"}
    }
}
function Get-WindowsOptions {
    $opt=@{Jobs=$Jobs;PassThru=$true;FailFast=$FailFast.IsPresent;StopAfter=$StopAfter;ReferenceRepo=$ReferenceRepo}
    if ($Level -ne 'L3') {$opt.Only=$plan.Windows}
    if ($PreviousExe) {$opt.PreviousExe=$PreviousExe}
    if ($GitWithLfs) {$opt.GitWithLfs=$GitWithLfs}
    if ($Action -eq 'Resume') {
        $opt.Mode='Resume'
        $opt.RunId=$RunId
        $opt.RetryFailed=$RetryFailed.IsPresent
    } elseif($Fresh) {$opt.Mode='Fresh'}
    return $opt
}
function Test-WindowResources {
    if (!$plan.Windows.Count) {return}
    if ('modules-lfs' -in $plan.Windows -and !$GitWithLfs) {throw 'Supply -GitWithLfs for selected LFS coverage.'}
    if (@($plan.Windows|Where-Object {$_ -in 'profile-compat','legacy-checkout'}).Count -and !$PreviousExe) {
        throw 'Supply the pinned migration executable via -PreviousExe.'
    }
    # Check executable-independent fixture prerequisites before the build.
    . "$PSScriptRoot\release-baselines.ps1"
    if ($PreviousExe) {$null=Assert-SgReleaseImage $PreviousExe '0.3.0'}
    if ('commit-signature' -in $plan.Windows -and
        !(Test-Path -LiteralPath (Join-Path ([Environment]::SystemDirectory) 'OpenSSH\ssh-keygen.exe') -PathType Leaf)) {
        throw 'Install the Windows OpenSSH client for the signature fixture.'
    }
    if ('workspace' -in $plan.Windows) {
        $id=& "$tools\git\cmd\git.exe" --no-optional-locks -C $ReferenceRepo rev-parse HEAD
        if ($id -cne '50d7101d461be04c6871f8fbe9a2ed53c7633689') {throw 'Unexpected upstream fixture.'}
    }
    if ($GitWithLfs -and "$(& $GitWithLfs lfs version)" -notmatch 'git-lfs/') {throw 'No Git LFS.'}
    $inputs=& "$PSScriptRoot\window-inputs.ps1"
    if (!$inputs.Count) {throw 'No window inputs.'}
    foreach ($file in $inputs.Keys) {
        if (!$file.EndsWith('.ps1')) {continue}
        $errors=$null
        [void][Management.Automation.Language.Parser]::ParseFile((Join-Path $root $file),[ref]$null,[ref]$errors)
        if ($errors) {throw "Invalid window script $file"}
    }
}
try {
    $arguments=@('--level',$Level)
    if ($Since) {$arguments+=@('--since',[IO.Path]::GetFullPath($Since,$startingLocation))}
    foreach ($file in $Changed) {$arguments+=@('--changed',$file)}
    if ($Snapshot) {$Snapshot=[IO.Path]::GetFullPath($Snapshot,$startingLocation)}
    if ($Action -eq 'Snapshot') {
        if (!$Snapshot) {$Snapshot=Join-Path $artifacts 'source.json'}
        $arguments+=@('--save',$Snapshot)
    }
    if ($Action -eq 'Verify' -and $Level -ne 'L3') {throw 'Only L3 verifies a release.'}
    if ($Action -eq 'Resume' -and (!$RunId -or $Level -eq 'L1' -or $Fresh)) {throw 'Resume requires L2 or L3 and a single -RunId.'}
    if ($Action -ne 'Resume' -and ($RunId -or $RetryFailed)) {throw 'RunId and RetryFailed require Resume.'}
    $plan=Get-SourcePlan $arguments
    Resolve-Selection $plan
    if ($Action -eq 'Snapshot') {
        return [pscustomobject]@{Snapshot=$Snapshot;Digest=$plan.Digest;Files=$plan.FileCount;Inventory=$plan.Inventory}
    }
    if ($Action -eq 'Plan') {return [pscustomobject]$plan}
    if ($Level -eq 'L3') {Assert-Snapshot}
    if ($Action -eq 'Verify') {
        if (!$EvidencePath) {throw 'Provide the local evidence map with -EvidencePath.'}
        $proof=Get-Content -LiteralPath $EvidencePath -Raw|ConvertFrom-Json -AsHashtable
        foreach ($k in 'Bundle','ReplayBundle','StandaloneRoot','StandaloneLog','CandidateReport','WindowReport','ReferenceReports',
            'PortableReport','PackageReport','BuildLog','BuildExe','SessionReport','AdjacentProfileReport','ExplorerReport','ArkeReport','CheckoutRuns') {
            if (!$proof[$k]) {throw "Missing formal evidence $k"}
        }
        $proof.WithPrevious=$proof.WithLfs=$proof.RequireUtf8=$proof.RequireFullDiff=$true
        $verified=& "$PSScriptRoot\verify-release.ps1" @proof
        if ($verified.Checkout.Transport -cnotcontains 'RemoteUNC') {throw 'Missing real SMB measurements.'}
        Assert-Snapshot
        return $verified
    }
    foreach ($paramName in 'RustExe','GitWithLfs','PreviousExe','ReferenceRepo') {
        $v=Get-Variable $paramName -ValueOnly
        if ($v) {Set-Variable $paramName -Value ([IO.Path]::GetFullPath($v,$startingLocation))}
    }
    Set-Location -LiteralPath $root
    $null=New-Item -ItemType Directory -Path $artifacts
    Write-Host "Validation $artifacts"
    $report=[ordered]@{Level=$Level;Phase=$Phase;Digest=$plan.Digest;Plan=$plan;Steps=@();Status='Running';ReleaseEligible=$false}
    Save-Validation
    if ($plan.DocumentsOnly -or (!$plan.Rust.Count -and !$plan.Windows.Count -and !$plan.SmokeScripts.Count)) {
        if($Action -eq 'Resume'){throw 'No window selection for recovery.'}
        Invoke-Tracked 'documentation' {
            & $python "$PSScriptRoot\preflight.py"
            if ($LASTEXITCODE) {throw 'Source check failed.'}
        }
        $report.Status='SourceChecked'
    } else {
        . "$PSScriptRoot\env.ps1"
        $tools=$sgTools
        $env:CARGO_NET_OFFLINE='true'
        if (!$RustExe) {$RustExe=Join-Path $env:CARGO_TARGET_DIR 'release\revgrove.exe'}
        if ($Level -ne 'L1') {Test-WindowResources}
        if ($Level -eq 'L3' -and $Phase -ne 'Windows' -and $Action -ne 'Resume') {
            Invoke-Tracked 'tools' {& "$PSScriptRoot\Test-Tools.ps1" -Full}
            Invoke-Tracked 'preflight' {& "$PSScriptRoot\verify-upgrade.ps1" -Candidate GPUI -Offline -NoUpdate -PlanOnly}
            if ($Phase -eq 'GPUI') {
                Invoke-Tracked 'isolated' {& "$PSScriptRoot\verify-upgrade.ps1" -Candidate GPUI -Offline -NoUpdate}
            } else {
                if (Test-Path -LiteralPath (Join-Path $env:CARGO_TARGET_DIR 'release')) {throw 'L3 needs an unused Release target.'}
                if ($Phase -eq 'Independent' -and (
                    [IO.Path]::GetFullPath($tools) -ine (Join-Path $root '.toolchain') -or
                    [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) -ine (Join-Path $root 'target'))) {
                    throw 'Independent replay requires a separate local .toolchain and target.'
                }
                Invoke-Tracked 'cold' {& "$PSScriptRoot\build.ps1" -Offline -Test -Lint -Package -Separate:($Phase -eq 'Independent')}
            }
        } elseif ($Level -ne 'L3' -and $Action -ne 'Resume') {
            if ($plan.Rust.Count) {
                & "$PSScriptRoot\shaders.ps1" |Out-Host
                $trace=Join-Path $artifacts 'git-process.ndjson'
                [IO.File]::Open($trace,'CreateNew','Write','None').Dispose()
                $env:REVGROVE_PROCESS_TRACE=$trace
                Invoke-CargoStep 'format' @('fmt','--all','--check')
                $targets=@($plan.Rust|ForEach-Object {$_.Package}|Sort-Object -Unique)
                $lint=@('clippy','--release','--locked','--offline','--all-targets')
                foreach ($package in $targets) {
                    if ($package -eq 'workspace') {$lint+='--workspace'} else {$lint+=@('-p',$package)}
                }
                Invoke-CargoStep 'clippy' ($lint+@('--','-D','warnings'))
                foreach ($test in $plan.Rust) {
                    $flags=@('test','--release','--locked','--offline')
                    if ($test.Package -eq 'workspace') {$flags+='--workspace'} else {$flags+=@('-p',$test.Package)}
                    switch ($test.Target) {
                        'bin' {$flags+=@('--bin','revgrove')}
                        'lib' {$flags+='--lib'}
                        'all' {}
                        default {$flags+=@('--test',$test.Target)}
                    }
                    Invoke-CargoStep ("test-"+$test.Package+"-"+$test.Target) ($flags+@('--','--include-ignored'))
                }
            }
            if ($plan.SmokeScripts.Count -and $Level -eq 'L1') {
                foreach($file in $plan.SmokeScripts) {
                    $errors=$null
                    [void][Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot $file),[ref]$null,[ref]$errors)
                    if ($errors) {throw "Invalid script $file"}
                }
            }
            if ($plan.Windows.Count) {
                Invoke-Tracked 'candidate' {& "$PSScriptRoot\build.ps1" -Offline}
                if ([IO.Path]::GetFullPath($RustExe) -ine (Join-Path $env:CARGO_TARGET_DIR 'release\revgrove.exe')) {throw 'L2 must use its freshly checked build.'}
            }
        }
        $report.Status='StagePassed'
        if ($plan.Windows.Count -and ($Level -eq 'L2' -or $Phase -eq 'Windows' -or $Action -eq 'Resume')) {
            $options=Get-WindowsOptions
            $options.RustExe=$RustExe
            $path=& "$PSScriptRoot\windows-acceptance.ps1" @options
            $record=Get-Content -LiteralPath $path -Raw|ConvertFrom-Json -AsHashtable
            $report.Windows=@{Report=$path;RunId=$record.ExecutionId;Executed=$record.Executed;Reused=$record.Reused}
            if (!$record.Passed) {$report.Status='Paused'} else {
                $report.Verified=& "$PSScriptRoot\verify-acceptance.ps1" -ReportPath $path -ExpectedExeSha256 (Get-FileHash -LiteralPath $RustExe).Hash -RequireFull:($Level -eq 'L3')
            }
        }
    }
    if ($Level -eq 'L3') {Assert-Snapshot}
    [pscustomobject]$report
} catch {
    if ($report) {$report.Status='Failed'}
    throw
} finally {
    if ($report) {Save-Validation}
    Set-Location -LiteralPath $startingLocation
    foreach ($name in [Environment]::GetEnvironmentVariables('Process').Keys) {
        if (!$priorEnv.ContainsKey($name)) {[Environment]::SetEnvironmentVariable($name,[NullString]::Value,'Process')}
    }
    foreach ($k in $priorEnv.Keys) {
        if ([Environment]::GetEnvironmentVariable($k,'Process') -cne $priorEnv[$k]) {[Environment]::SetEnvironmentVariable($k,$priorEnv[$k],'Process')}
    }
}
