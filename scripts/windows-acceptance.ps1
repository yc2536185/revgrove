#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Desktop','Workspace','History','Diff','Operations','Remote')]
    [string[]]$Suite=@('All'),
    [string]$GitWithLfs,[string]$PreviousExe,
    [string]$ReferenceRepo=(Join-Path $PSScriptRoot '..\..\SourceGit'),
    [string[]]$Only=@(),
    [switch]$FailFast,[switch]$PassThru,
    [ValidateRange(1,3)][int]$Jobs=1,
    [ValidateSet('New','Fresh','Plan','Resume','Status')][string]$Mode='New',
    [ValidatePattern('^[0-9a-f]{32}$')][string]$RunId,
    [ValidateRange(1,9999)][int]$StopAfter=9999,
    [switch]$RetryFailed
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or ![Environment]::Is64BitProcess) {throw 'Windows x64 is required'}
. "$PSScriptRoot\release-baselines.ps1"
. "$PSScriptRoot\acceptance-proof.ps1"
$root=Split-Path $PSScriptRoot
$store=Join-Path $root '.local\acceptance'
$existing=$Mode -in 'Resume','Status' -or ($Mode -eq 'Plan' -and $RunId)
if ($existing -and !$RunId) {throw 'Pass -RunId for recovery or status.'}
if (!$existing -and $RunId) {throw 'New and Fresh never accept a prior RunId.'}
if ($RetryFailed -and $Mode -ne 'Resume') {throw '-RetryFailed requires -Mode Resume.'}
if (!$RunId) {$RunId=[guid]::NewGuid().ToString('N')}
$dir=Join-Path $store $RunId
$tools=if ($env:REVGROVE_TOOLCHAIN_ROOT) {$env:REVGROVE_TOOLCHAIN_ROOT}else{Join-Path $root '.toolchain'}
$tools=(Resolve-Path -LiteralPath $tools).ProviderPath
$shell=Join-Path $PSHOME 'pwsh.exe'
$lease=$null
$lane=$null
try {
    if ($existing) {
        $key=Get-RgKey $dir
        if ($Mode -ne 'Status') {$lease=[IO.File]::Open("$dir\run.lock",'Open','ReadWrite','None')}
        $manifest=Read-RgRecord $dir manifest $key
        $oldReport=Read-RgRecord $dir report $key
        $prior=$manifest.Context.Request
        foreach ($k in 'Suite','Only','RustExe','GitWithLfs','PreviousExe','ReferenceRepo','Jobs') {
            if (!$PSBoundParameters.ContainsKey($k)) {Set-Variable -Name $k -Value $prior[$k]}
        }
    }
    $source=(Resolve-Path -LiteralPath $RustExe).ProviderPath
    if ($GitWithLfs) {$GitWithLfs=(Resolve-Path -LiteralPath $GitWithLfs).ProviderPath}
    if ($PreviousExe) {$PreviousExe=(Resolve-Path -LiteralPath $PreviousExe).ProviderPath}
    $request=[ordered]@{Suite=@($Suite);Only=@($Only);Jobs=$Jobs;RustExe=$source;Tools=$tools
        GitWithLfs=[string]$GitWithLfs;PreviousExe=[string]$PreviousExe;ReferenceRepo=[IO.Path]::GetFullPath($ReferenceRepo)}
    $cases=@(Get-RgCaseSet $request)
    $context=Get-RgInputs $request $cases
    $binary=Join-Path $dir 'revgrove.exe'
    $sha=$context.SHA256
    $reuse=@{};$failures=@{};$review=@{};$latest=@{}
    if ($existing) {
        Test-RgFrozen $manifest.Context $context
        Import-RgWorker $context.Inputs
        $audit=Test-RgLedger $dir $manifest $oldReport -Final:($oldReport.Passed) -Inspect:($Mode -eq 'Status')
        $reuse=$audit.Reuse;$failures=$audit.Failures;$review=$audit.Review;$latest=$audit.Latest
    }
    $selected=@(for ($i=0;$i -lt $cases.Count;$i++){if(!$reuse[$cases[$i].Label]){$i}})
    if ($Mode -in 'Plan','Status') {
        [pscustomobject]@{ExecutionId=if($existing){$RunId}else{$null}
            State=if($existing){$oldReport.State}else{'Planned'};SHA256=$sha
            Selected=@($cases.Label);ToRun=@(foreach($i in $selected){$cases[$i].Label})
            Reusable=@($reuse.Keys|Sort-Object);NeedsReview=@($review.Keys|Sort-Object)
            InFlight=@($latest.Keys|Where-Object {$latest[$_].Status -eq 'Running'})
            Failed=@($failures.Keys|Where-Object {$latest[$_].Status -eq 'Failed'})
            Exclusive=@($context.Cases|Where-Object Resource -eq 'exclusive'|ForEach-Object Label)}
        return
    }
    if ($existing -and @($failures.Keys|Where-Object {!$reuse[$_]}).Count -and !$RetryFailed) {
        throw 'Review failed attempts, then explicitly use -RetryFailed. Two consecutive clean attempts are required.'
    }
    $lane=Enter-RgDesktopLane
    if (!$existing) {
        Import-RgWorker $context.Inputs
        $null=New-Item -ItemType Directory -Path $dir,"$dir\attempts"
        $key=Get-RgKey $dir -Create
        $lease=[IO.File]::Open("$dir\run.lock",'CreateNew','ReadWrite','None')
        [IO.File]::Copy($source,$binary,$false)
        if ((Get-FileHash -LiteralPath $binary).Hash -cne $sha) {throw 'Executable changed during copy.'}
        $manifest=[ordered]@{Id=$RunId;Time=[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds();Context=$context}
        Write-RgRecord $dir manifest $manifest $key
    }
    Write-Host "Artifacts $dir"
    $migration=$null
    if ('profile-compat' -in $cases.Label -or 'legacy-checkout' -in $cases.Label) {
        $old=Join-Path $dir 'previous.exe'
        if (!$existing) {[IO.File]::Copy($PreviousExe,$old,$false)}
        $migration=[ordered]@{Version='0.3.0';SHA256=(Assert-SgReleaseImage $old '0.3.0')}
        foreach ($case in $cases) {
            if ($case.Label -in 'profile-compat','legacy-checkout') {$case.Flags.PreviousExe=$old}
        }
    }
    $rows=[Collections.Generic.SortedDictionary[int,object]]::new()
    $attempts=[Collections.Generic.List[object]]::new()
    $round=1
    if ($existing) {
        $round=1+$oldReport.Round
        foreach ($attempt in $oldReport.Attempts) {
            if ($attempt.Status -ceq 'Running') {$attempt.Status='Interrupted'}
            $attempts.Add($attempt)
        }
        for ($i=0;$i -lt $cases.Count;$i++) {
            $name=$cases[$i].Label
            if ($reuse[$name]) {
                $row=$oldReport.Results|Where-Object Name -ceq $name
                $row.Disposition='Reused'
                $rows.Add($i,$row)
            }
        }
    }
    $report=[ordered]@{
        Schema=2;ExecutionId=$RunId;Round=$round;State='Running'
        ManifestSha256=(Get-FileHash -LiteralPath "$dir\manifest.json").Hash
        Time=(Get-Date).ToString('o');Jobs=$Jobs;Requested=$cases.Count;Completed=0;Failed=0;Passed=$false
        Executed=0;Reused=$reuse.Count;Retried=0;Invalidated=@($selected|Where-Object {$latest[$cases[$_].Label]}).Count
        Version=$context.Version;SHA256=$sha;Migration=$migration;Platform=$context.Environment.OS
        Inputs=$context.Inputs;Results=@();Attempts=@()
    }

function New-CaseProcessInfo($Case) {
    $options=ConvertTo-Json -InputObject $case.Flags -Compress
    $child=Join-Path $PSScriptRoot 'acceptance-child.ps1'
    $info=[Diagnostics.ProcessStartInfo]::new()
    $info.FileName=$shell
    $info.WorkingDirectory=$root
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $info.RedirectStandardOutput=$true
    $info.RedirectStandardError=$true
    $info.StandardOutputEncoding=[Text.UTF8Encoding]::new($false)
    $info.StandardErrorEncoding=[Text.UTF8Encoding]::new($false)
    foreach ($key in @($info.Environment.Keys)) {
        if ($key -match '^(GIT_|REVGROVE_|SG_|SOURCEGIT_|XDG_)') {$null=$info.Environment.Remove($key)}
    }
    $info.Environment['REVGROVE_TOOLCHAIN_ROOT']=$tools
    $info.Environment['GIT_CONFIG_GLOBAL']='NUL'
    $info.Environment['GIT_CONFIG_NOSYSTEM']='1'
    $info.Environment['GIT_TERMINAL_PROMPT']='0'
    $info.Environment['GIT_ALLOW_PROTOCOL']='file'
    $info.Environment['PATH']="$tools\git\cmd;$PSHOME;$env:SystemRoot\System32;$env:SystemRoot"
    foreach ($arg in @('-NoProfile','-NonInteractive','-File',$child,'-CaseFile',(Split-Path $case.Script -Leaf),
                       '-RustExe',$binary,'-OptionsJson',$options)) {
        $info.ArgumentList.Add($arg)
    }
    $info
}

function Save-CaseProgress {
    $report.Results=@($rows.Values)
    $report.Completed=$rows.Count
    $report.Failed=@($report.Results|Where-Object ExitCode -ne 0).Count
    $report.Attempts=$attempts.ToArray()
    Write-RgRecord $dir report $report $key
}
function Complete-Case($Slot) {
    $case=$cases[$Slot.Index]
    $a=$Slot.Attempt
    $log=Join-Path $dir ($case.Label+'.log')
    $text=$Slot.Worker.ReadLog()
    $workerExit=$Slot.Worker.GetExitCode()
    $status=$workerExit
    $failure=$Slot.Worker.Failure
    if ($workerExit -eq 0 -and !$text.Contains('窗口记录 · UTF-8')) {
        $failure=($failure+' Missing UTF-8 child marker').Trim()
    }
    if (!$Slot.Worker.Drained) {$failure=($failure+' Job not drained.').Trim()}
    $notes=@($text -split '\r?\n'|Where-Object {$_ -match '^PASS|^Artifacts '})
    if ($failure) {
        if ($status -eq 0) {$status=1}
        $text+=[Environment]::NewLine+"Runner failure (worker exit=$workerExit) $failure"+[Environment]::NewLine
    }
    $archive=Join-Path $dir ("attempts\"+$a.Id+'.log')
    Write-RgAtomic $archive $text
    Write-RgAtomic $log $text -Replace
    $a.Seconds=[Math]::Round($Slot.Clock.Elapsed.TotalSeconds,3)
    $a.WorkerExitCode=$workerExit
    $a.ExitCode=$status
    $a.RunnerFailure=$failure
    $a.LogSHA256=(Get-FileHash -LiteralPath $archive).Hash
    $a.TraceSHA256=(Get-FileHash -LiteralPath "$dir\attempts\$($a.Id)\git-process.ndjson").Hash
    $a.Drained=$Slot.Worker.Drained
    $a.Processes=$Slot.Worker.TotalProcesses
    $a.ActiveAtExit=$Slot.Worker.ActiveAtExit
    $a.DrainMs=$Slot.Worker.DrainMilliseconds
    $a.Status=if ($status) {'Failed'} else {'Passed'}
    $rows.Add($Slot.Index,[pscustomobject][ordered]@{
        Group=$case.Group;Name=$case.Label;Seconds=$a.Seconds;AttemptId=$a.Id;Attempts=$a.Number
        Disposition=if ($a.Number -gt 1) {'Retried'}else{'New'}
        Flaky=($status -eq 0 -and $failures.ContainsKey($case.Label))
        ExitCode=$status;WorkerExitCode=$workerExit;RunnerFailure=$failure;LogSHA256=$a.LogSHA256;Notes=$notes
    })
    Save-CaseProgress
    Write-Host ("[{0}/{1}] {2}  exit={3}  {4:n1}s" -f $report.Completed,$report.Requested,$case.Label,$status,$a.Seconds)
    if ($status -ne 0) {Get-Content -LiteralPath $log -Tail 8|Write-Host}
}
$active=[Collections.Generic.List[object]]::new()
$next=0
$stopDispatch=$false
Save-CaseProgress
try {
    while ($true) {
        foreach ($slot in $active.ToArray()) {
            $ready=$slot.Worker.IsReady()
            if ($FailFast -and $slot.Worker.HasFailed) {$stopDispatch=$true}
            if (!$ready) {continue}
            $slot.Clock.Stop()
            Complete-Case $slot
            if ($FailFast -and $report.Failed) {$stopDispatch=$true}
            $slot.Worker.Dispose()
            $null=$active.Remove($slot)
        }
        while ($next -lt $selected.Count -and $active.Count -lt $Jobs -and !$stopDispatch -and $next -lt $StopAfter) {
            $index=$selected[$next]
            $def=$context.Cases[$index]
            if ($active.Count -and ($def.Resource -eq 'exclusive' -or $active[0].Exclusive)) {break}
            $info=New-CaseProcessInfo $cases[$index]
            $prev=$latest[$def.Label]
            $a=[ordered]@{
                Name=$def.Label;Group=$def.Group;Round=$round;Status='Running';Id=[guid]::NewGuid().ToString('N')
                Number=if($prev){1+$prev.Number}else{1};Parent=if($prev){$prev.Id}else{$null}
                StartedUtcMs=[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
            }
            $slot=[pscustomobject]@{
                Index=$index;Worker=[RevGroveAcceptanceWorker]::new();Clock=[Diagnostics.Stopwatch]::StartNew()
                Attempt=$a;Exclusive=($def.Resource -eq 'exclusive')
            }
            $active.Add($slot)
            $traceDir=Join-Path "$dir\attempts" $a.Id
            $null=New-Item -ItemType Directory -Path $traceDir
            $traceFile=Join-Path $traceDir 'git-process.ndjson'
            [IO.File]::Open($traceFile,'CreateNew','Write','None').Dispose()
            $info.Environment['REVGROVE_PROCESS_TRACE']=$traceFile
            $slot.Worker.Start($info,$a.Id)
            $a.WorkerPid=$slot.Worker.ProcessId
            $a.Assigned=$slot.Worker.Assigned
            $a.StartMs=$slot.Worker.StartMilliseconds
            $attempts.Add($a)
            $report.Executed++
            if($prev){$report.Retried++}
            # Persist the lease before allowing the child to launch any fixtures.
            Save-CaseProgress
            $slot.Worker.Admit()
            $next++
        }
        if (!$active.Count) {break}
        [Threading.Thread]::Sleep(25)
    }
} finally {
    foreach ($slot in $active) {
        try {$slot.Worker.Dispose()} catch {Write-Warning $_.Exception.Message -WarningAction Continue}
    }
}
# Re-enumerate the selected scripts, binary and environment before publishing.
Test-RgFrozen $context (Get-RgInputs $request @(Get-RgCaseSet $request))
$audit=Test-RgLedger $dir $manifest $report
$report.State=if ($report.Failed) {'Failed'} elseif ($audit.Review.Count) {'ReviewRequired'}
    elseif ($audit.Reuse.Count -ne $report.Requested) {'Paused'} else {'Passed'}
$report.Passed=$report.State -ceq 'Passed'
if ($report.Passed) {$null=Test-RgLedger $dir $manifest $report -Final}
Save-CaseProgress
if ($report.Failed) {throw "Failed $($report.Failed) of $($report.Completed) scenarios; see $dir\report.json"}
if ($report.State -eq 'ReviewRequired') {throw 'Review required. Confirm the intermittent result in a new isolated attempt with -RetryFailed.'}
if ($report.Passed) {Write-Host "PASS $($report.Completed) Windows scenarios for $sha"}
else {Write-Host "PAUSED $RunId ($($report.Completed)/$($report.Requested))"}
if ($PassThru) {Write-Output "$dir\report.json"}
} finally {
    if ($lease) {$lease.Dispose()}
    Exit-RgDesktopLane $lane
}
