#Requires -Version 7.2
# Fault injection only in a private inert fixture. Never invoke real Git writes.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$dir=Join-Path (Split-Path $PSScriptRoot) ('.local\resume-tests\'+[guid]::NewGuid().ToString('N'))
$tools=Join-Path $dir 'tools'
$files=Join-Path $dir 'scripts'
$null=New-Item -ItemType Directory -Path $files,"$tools\git\cmd"
$binary="$dir\inert.txt"
[IO.File]::WriteAllText($binary,'inert')
[IO.File]::WriteAllText("$tools\git\cmd\git.exe",'fixture')
foreach ($name in 'acceptance-child.ps1','AcceptanceWorker.cs','acceptance-proof.ps1','windows-acceptance.ps1','window-inputs.ps1','verify-acceptance.ps1','release-baselines.ps1') {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $files
}
foreach ($name in (& "$PSScriptRoot\window-inputs.ps1").Keys) {
    $leaf=Split-Path -Leaf $name
    if ($leaf -notlike '*-smoke.ps1' -and !(Test-Path -LiteralPath "$files\$leaf")) {[IO.File]::WriteAllText("$files\$leaf",'inert')}
}
@'
param($GitWithLfs,$PreviousExe)
foreach ($n in 'first','second','history-marks','history-marks-readonly','flaky','interrupt') {
    [pscustomobject]@{Label=$n;Group='History';Script="$PSScriptRoot\$n-smoke.ps1";Flags=@{Name=$n}}
}
'@|Set-Content "$files\window-matrix.ps1" -Encoding utf8NoBOM
foreach ($name in 'first','second','history-marks','history-marks-readonly','flaky','interrupt') {
@'
param($Name,$RustExe)
$run=Split-Path $RustExe
$marker=Join-Path $run "$Name.first"
$attempt=[guid]::NewGuid().ToString('N')
if ($Name -eq 'flaky' -and !(Test-Path $marker)) {
    [IO.File]::WriteAllText($marker,$attempt)
    throw 'intentional first attempt failure'
}
if ($Name -eq 'interrupt' -and !(Test-Path $marker)) {
    [IO.File]::WriteAllText($marker,"$PID")
    Start-Sleep -Seconds 90
    throw 'should have been interrupted'
}
"PASS $Name $attempt"
'@|Set-Content "$files\$name-smoke.ps1" -Encoding utf8NoBOM
}
$invoke="$files\windows-acceptance.ps1"
$verify="$files\verify-acceptance.ps1"
$totals=[Collections.Generic.List[string]]::new()
function Assert-Case([bool]$Condition,[string]$Name) {
    if (!$Condition) {throw "Assertion failed $Name"}
    $totals.Add($Name)
    Write-Host "PASS $Name"
}
function Refuse([string]$Name,[string]$Message,[scriptblock]$Command) {
    $why=''
    try {$null=& $Command} catch {$why=$_.Exception.Message}
    if ($why -notmatch $Message) {throw "Unexpected result for $Name ($why)"}
    Assert-Case $true $Name
}
function New-Sample([string[]]$Names=@('first','second')) {
    & $invoke -RustExe $binary -Only $Names -StopAfter 1 -PassThru
}
function Read-Report([string]$Path) {
    Get-Content -LiteralPath $Path -Raw|ConvertFrom-Json -AsHashtable
}
$old=$env:REVGROVE_TOOLCHAIN_ROOT
try {
    $env:REVGROVE_TOOLCHAIN_ROOT=$tools
    $p=New-Sample
    $r=Read-Report $p
    $id=$r.ExecutionId
    $plan=& $invoke -Mode Plan -RunId $id
    Assert-Case ($r.State -eq 'Paused' -and !$r.Passed -and $r.Completed -eq 1 -and $plan.Reusable[0] -ceq 'first' -and $plan.ToRun[0] -ceq 'second') 'pause and preview exact remainder'
    Refuse 'partial report is not a release' 'Incomplete' { & $verify -ReportPath $p }
    Refuse 'mismatched selection' 'Selection' { & $invoke -Mode Resume -RunId $id -Only 'second' }
    Refuse 'different parallelism' 'Selection' { & $invoke -Mode Resume -RunId $id -Jobs 2 }
    Refuse 'duplicate scenario' 'Duplicate' { & $invoke -Mode Plan -RustExe $binary -Only first,first }
    foreach($file in @("$files\first-smoke.ps1","$files\WindowProbe.cs",$binary,"$tools\git\cmd\git.exe")) {
        $original=[IO.File]::ReadAllBytes($file)
        try {
            [IO.File]::AppendAllText($file,"# different")
            Refuse ("invalidate "+(Split-Path $file -Leaf)) 'changed' {& $invoke -Mode Resume -RunId $id}
        } finally {[IO.File]::WriteAllBytes($file,$original)}
    }
    $null=& $invoke -Mode Resume -RunId $id
    $ok=& $verify -ReportPath $p
    Assert-Case ($ok.Executed -eq 1 -and $ok.Reused -eq 1 -and $ok.Completed -eq 2 -and $ok.Attempts -eq 2) 'resume skipped only validated work'
    Refuse 'small suite cannot pass a full release' 'full release' {& $verify -ReportPath $p -RequireFull}
    $null=& $invoke -Mode Resume -RunId $id
    $again=& $verify -ReportPath $p
    Assert-Case ($again.Reused -eq 2 -and $again.Executed -eq 0) 'finished execution is idempotent'
    $raw=[IO.File]::ReadAllBytes($p)
    try {
        $bad=Read-Report $p
        $bad.Results+=@($bad.Results[0])
        $bad.Passed=$true
        $bad|ConvertTo-Json -Compress -Depth 30|Set-Content $p -Encoding utf8NoBOM -NoNewline
        Refuse 'forged success or duplicate rows' 'seal' {& $verify -ReportPath $p}
        Refuse 'forged report cannot resume' 'seal' {& $invoke -Mode Resume -RunId $id}
    } finally {[IO.File]::WriteAllBytes($p,$raw)}
    $file=Join-Path (Split-Path $p) 'first.log'
    $log=[IO.File]::ReadAllBytes($file)
    try {
        [IO.File]::AppendAllText($file,"forged")
        Refuse 'modified log rejected' 'log changed' {& $invoke -Mode Resume -RunId $id}
        [IO.File]::Move($file,$file+'.hold')
        Refuse 'missing log rejected' 'file|path|文件|找不到' {& $verify -ReportPath $p}
    } finally {[IO.File]::WriteAllBytes($file,$log)}
    $other=& $invoke -Mode Fresh -Only first,second -RustExe $binary -PassThru
    $clean=& $verify -ReportPath $other
    Assert-Case ($clean.ExecutionId -cne $id -and !$clean.Reused -and $clean.Executed -eq 2) 'fresh execution has independent receipts'
    $group=New-Sample @('history-marks','history-marks-readonly')
    $g=Read-Report $group
    $null=& $invoke -Mode Resume -RunId $g.ExecutionId
    $ok=& $verify -ReportPath $group
    Assert-Case ($ok.Reused -eq 0 -and $ok.Executed -eq 2 -and $ok.Attempts -eq 3) 'atomic group repeated from the start'
    $new=@(Get-ChildItem "$dir\.local\acceptance" -Directory|ForEach-Object Name)
    Refuse 'first failure is retained' 'Failed 1 of 1' {& $invoke -RustExe $binary -Only flaky}
    $retry=@(Get-ChildItem "$dir\.local\acceptance" -Directory|Where-Object Name -notin $new)
    $fid=$retry[0].Name
    $fpath=Join-Path $retry[0].FullName 'report.json'
    Refuse 'failed attempt requires explicit review' 'RetryFailed' {& $invoke -Mode Resume -RunId $fid}
    Refuse 'one successful retry is not sufficient' 'Review required' {& $invoke -Mode Resume -RunId $fid -RetryFailed}
    $null=& $invoke -Mode Resume -RunId $fid -RetryFailed
    $ok=& $verify -ReportPath $fpath
    Assert-Case ($ok.FailedAttempts -eq 1 -and $ok.Flaky[0] -ceq 'flaky' -and $ok.Attempts -eq 3) 'two independent recoveries retain failure and flaky flag'
    $before=@(Get-ChildItem "$dir\.local\acceptance" -Directory|ForEach-Object Name)
    $start=[Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
    $start.UseShellExecute=$false
    $start.CreateNoWindow=$true
    foreach ($arg in '-NoProfile','-NonInteractive','-Command',("& '"+$invoke.Replace("'","''")+"' -RustExe '"+$binary.Replace("'","''")+"' -Only first,interrupt")) {
        $start.ArgumentList.Add($arg)
    }
    $child=[Diagnostics.Process]::Start($start)
    try {
        $until=[datetime]::UtcNow.AddSeconds(30)
        do {
            if ($child.HasExited -or [datetime]::UtcNow -gt $until) {throw 'Interruption fixture startup failed'}
            [Threading.Thread]::Sleep(60)
            $fresh=@(Get-ChildItem "$dir\.local\acceptance" -Directory|Where-Object Name -notin $before)
        } until ($fresh.Count -eq 1 -and (Test-Path "$($fresh[0].FullName)\interrupt.first"))
        $iid=$fresh[0].Name
        Refuse 'exclusive runner lease' 'used|locked|another|正在|占用|使用|访问' {& $invoke -Mode Resume -RunId $iid}
        $child.Kill()
        if (!$child.WaitForExit(6000)) {throw 'Parent did not exit.'}
    } finally {
        if (!$child.HasExited) {$child.Kill()}
        $child.Dispose()
    }
    $null=& $invoke -Mode Resume -RunId $iid
    $ok=& $verify -ReportPath "$($fresh[0].FullName)\report.json"
    Assert-Case ($ok.InterruptedAttempts -eq 1 -and $ok.Reused -eq 1 -and $ok.Executed -eq 1) 'hard interruption recovers only cleanly completed cases'
    . "$PSScriptRoot\session-events.ps1"
    $file="$dir\stress.tsv"
    foreach ($failure in 'error Load','error File','write-ok','checkout-unavailable') {
        [IO.File]::WriteAllLines($file,[string[]](@('tab-evicted','tab-resumed','palette-open-worktree',$failure)|ForEach-Object {"0"+[char]9+$_}))
        Refuse "stress refuses $failure" 'error or write' {Assert-RgStressEvents $file 1}
    }
    [pscustomobject]@{Passed=$true;Assertions=$totals.Count;Evidence=$dir}
} finally {$env:REVGROVE_TOOLCHAIN_ROOT=$old}
