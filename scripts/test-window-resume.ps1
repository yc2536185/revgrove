#Requires -Version 7.2
# Real private-window comparison. Only the coordinator process created below
# may be terminated. Its workers and their disposable checkouts belong to it.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$RustExe,[ValidateRange(90,900)][int]$DeadlineSeconds=300)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$runner=Join-Path $PSScriptRoot 'windows-acceptance.ps1'
$verify=Join-Path $PSScriptRoot 'verify-acceptance.ps1'
$root=Split-Path $PSScriptRoot
$program=(Resolve-Path -LiteralPath $RustExe).ProviderPath
$sha=(Get-FileHash -LiteralPath $program).Hash
if ((Get-Item $program).VersionInfo.ProductName -cne 'RevGrove') {throw 'Use a trusted RevGrove build.'}
$selection='welcome','history-marks','history-marks-readonly','diff-adjacent','diff-adjacent-readonly','reference-review'
$folder=Join-Path $root ('.local\window-recovery\'+[guid]::NewGuid().ToString('N'))
$null=New-Item -ItemType Directory -Path $folder
Write-Host "Comparison $folder"
$result=[ordered]@{Passed=$false;SHA256=$sha;Selection=$selection}
$clock=[Diagnostics.Stopwatch]::StartNew()
try {
    $fresh=& $runner -Mode Fresh -Only $selection -RustExe $program -PassThru
    $result.FreshMs=$clock.ElapsedMilliseconds
    $result.Fresh=& $verify -ReportPath $fresh -ExpectedExeSha256 $sha
    if ($result.Fresh.Completed -ne 6 -or $result.Fresh.Reused -ne 0) {throw 'Need a full comparison control.'}

    $proc=[Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
    $proc.UseShellExecute=$false
    $proc.CreateNoWindow=$true
    $proc.WorkingDirectory=$root
    $proc.RedirectStandardOutput=$proc.RedirectStandardError=$true
    $proc.StandardOutputEncoding=$proc.StandardErrorEncoding=[Text.Encoding]::UTF8
    $proc.Environment['REVGROVE_RUNNER_PATH']=$runner
    $proc.Environment['REVGROVE_RUNNER_INPUT']=$program
    $proc.Environment['REVGROVE_RUNNER_CASES']=$selection -join ','
    foreach ($arg in '-NoProfile','-NonInteractive','-Command',
        '& $env:REVGROVE_RUNNER_PATH -Mode New -RustExe $env:REVGROVE_RUNNER_INPUT -Only ($env:REVGROVE_RUNNER_CASES -split ",") -FailFast') {
        $proc.ArgumentList.Add($arg)
    }
    $prior=@(Get-ChildItem -LiteralPath "$root\.local\diff-adjacent-smoke" -Directory|ForEach-Object Name)
    $clock.Restart()
    $parent=[Diagnostics.Process]::Start($proc)
    $worker=$null
    try {
        $stderr=$parent.StandardError.ReadToEndAsync()
        $first=$parent.StandardOutput.ReadLineAsync()
        if (!$first.Wait(30000) -or $first.Result -notmatch '^Artifacts (.+)$') {throw 'Private runner did not announce a folder.'}
        $run=$Matches[1]
        $stdout=$parent.StandardOutput.ReadToEndAsync()
        $id=Split-Path -Leaf $run
        if ($id -cnotmatch '^[0-9a-f]{32}$' -or $run -ine (Join-Path $root ".local\acceptance\$id")) {throw 'Unexpected runner output.'}
        $path=Join-Path $run 'report.json'
        do {
            if ($parent.HasExited -or $clock.Elapsed.TotalSeconds -gt $DeadlineSeconds) {throw 'No checkpoint before the deadline.'}
            [Threading.Thread]::Sleep(80)
            if (!(Test-Path -LiteralPath $path)) {continue}
            try {$journal=Get-Content -Raw -LiteralPath $path|ConvertFrom-Json -AsHashtable} catch [IO.IOException] {continue}
            if ($journal.Failed) {throw 'The interrupted matrix failed before the stop point.'}
            if ($journal.Completed -ne 3 -or $journal.Attempts.Count -ne 4) {continue}
            $pending=$journal.Attempts[-1]
            if ($pending.Status -cne 'Running' -or $pending.Name -cne 'diff-adjacent') {continue}
            $w=@(Get-ChildItem "$root\.local\diff-adjacent-smoke" -Directory|Where-Object Name -notin $prior)
            if ($w.Count -ne 1) {continue}
            $events=Join-Path $w[0].FullName 'events.tsv'
            if (!(Test-Path $events) -or !(Test-Path (Join-Path $w[0].FullName 'layout.json'))) {continue}
            try {$ready=Get-Content -LiteralPath $events -Raw -ErrorAction Stop} catch [IO.IOException] {continue}
            if ($ready -notmatch '\thistory-complete') {continue}
            $worker=[Diagnostics.Process]::GetProcessById($pending.WorkerPid)
            $null=$worker.Handle
            if ($worker.HasExited -or $worker.StartTime -lt $parent.StartTime -or $parent.HasExited) {throw 'Worker identity changed.'}
            $result.InterruptedCase=$pending.Name
            $result.ObservedWindow=$w[0].Name
            $result.PartialId=$id
            $result.Before=@($journal.Results|ForEach-Object {$_.AttemptId})
            $parent.Kill()
            break
        } while ($true)
        if (!$parent.WaitForExit(10000) -or !$worker.WaitForExit(10000)) {throw 'The private job did not end.'}
        $result.PartialMs=$clock.ElapsedMilliseconds
        $result.WorkerExited=$worker.HasExited
        [IO.File]::WriteAllText("$folder\partial.log",$stdout.GetAwaiter().GetResult()+$stderr.GetAwaiter().GetResult())
    } finally {
        if (!$parent.HasExited) {$parent.Kill();$null=$parent.WaitForExit(8000)}
        $parent.Dispose()
        if($worker){$worker.Dispose()}
    }
    $state=& $runner -Mode Plan -RunId $id
    if ($state.Reusable.Count -ne 3 -or $state.ToRun.Count -ne 3 -or
        $state.InFlight.Count -ne 1 -or $state.InFlight[0] -cne 'diff-adjacent') {throw 'Incorrect recovery plan.'}
    [IO.File]::Copy($path,"$folder\interrupted.json",$false)
    $clock.Restart()
    $resumed=& $runner -Mode Resume -RunId $id -PassThru
    $result.ResumeMs=$clock.ElapsedMilliseconds
    $result.Recovered=& $verify -ReportPath $resumed -ExpectedExeSha256 $sha
    $after=Get-Content -LiteralPath $path -Raw|ConvertFrom-Json -AsHashtable
    if ($result.Recovered.Reused -ne 3 -or $result.Recovered.Executed -ne 3 -or
        $result.Recovered.InterruptedAttempts -ne 1 -or $result.Recovered.Completed -ne 6 -or
        $result.Recovered.Attempts -ne 7 -or !$result.Recovered.Passed -or
        $result.Recovered.ExecutionId -ceq $result.Fresh.ExecutionId -or
        ($result.Before -join ',') -cne (($after.Results|Where-Object Disposition -ceq 'Reused'|ForEach-Object AttemptId) -join ',')) {
        throw 'Resume evidence mismatch.'
    }
    $result.SavedMs=$result.FreshMs-$result.ResumeMs
    $result.Passed=$true
    Write-Host "PASS $($result.Recovered.Reused) reused, $($result.Recovered.Executed) new. Fresh $($result.FreshMs) ms, resume $($result.ResumeMs) ms"
} finally {
    $result|ConvertTo-Json -Depth 12|Set-Content -LiteralPath "$folder\comparison.json" -Encoding utf8NoBOM
}
[pscustomobject]$result
