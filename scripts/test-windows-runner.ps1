#Requires -Version 7.2
# Exercises only the launcher, using a new inert project under .local.
# No production smoke script, GUI, Rust compiler or Git command is invoked.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) {throw 'Windows is required'}
$root=Join-Path (Split-Path $PSScriptRoot) ('.local\runner-tests\'+[guid]::NewGuid().ToString('N')+'\模拟 目录')
$scripts=Join-Path $root 'scripts'
$tools=Join-Path $root 'tools'
$runs=Join-Path $root '.local\acceptance'
$null=New-Item -ItemType Directory -Path $scripts,"$tools\git\cmd",$runs
Write-Host "Synthetic runner fixtures $root"
foreach ($name in 'windows-acceptance.ps1','acceptance-child.ps1','AcceptanceWorker.cs','window-inputs.ps1','release-baselines.ps1','acceptance-proof.ps1','verify-acceptance.ps1','session-events.ps1') {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $scripts
}
# Keep the runner's named inputs in sync with the production manifest.
# Only the inert matrix and its single synthetic smoke script run below.
$sources=& "$PSScriptRoot\window-inputs.ps1"
foreach ($rel in $sources.Keys) {
    if ($rel -cnotmatch '^scripts/([a-zA-Z0-9._-]+)$') {throw 'Unexpected fixture source'}
    $name=$Matches[1]
    if ($name -like '*-smoke.ps1' -or $name -eq 'window-matrix.ps1' -or
        (Test-Path -LiteralPath "$scripts\$name")) {continue}
    [IO.File]::WriteAllText("$scripts\$name",'Unused runner fixture')
}
$runner=Join-Path $scripts 'windows-acceptance.ps1'
$binary=Join-Path $root 'placeholder.txt'
[IO.File]::WriteAllText($binary,'Inert runner test input')
[IO.File]::WriteAllText("$tools\git\cmd\git.exe",'Unused runner fixture')
@'
param([string]$PreviousExe,[string]$GitWithLfs)
foreach ($name in 'one','two','a','b','c','fail','drain','orphan-error','orphan-zero','witness','later','edit-log','edit-input','edit-image','tree-a','tree-b') {
    $group=if ($name.StartsWith('tree-')) {'Remote'} else {'Desktop'}
    [pscustomobject]@{
        Group=$group;Label=$name;Script="$PSScriptRoot\fixture-smoke.ps1"
        Flags=@{Name=$name;Text='中文 空格 & [1]'}
    }
}
'@ | Set-Content -LiteralPath "$scripts\window-matrix.ps1" -Encoding utf8NoBOM
@'
param([string]$RustExe,[string]$Name,[string]$Text)
$dir=Split-Path $RustExe
if ($Text -cne '中文 空格 & [1]' -or $env:GIT_ALLOW_PROTOCOL -cne 'file' -or $env:REVGROVE_TEST_LEAK) {
    throw 'Argument or process environment isolation failed'
}
function Wait-Fixture([scriptblock]$Ready,[int]$Seconds=15) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    while (!(& $Ready)) {
        if ($clock.Elapsed.TotalSeconds -gt $Seconds) {throw "Barrier timed out for $Name"}
        [Threading.Thread]::Sleep(20)
    }
}
$started="$dir\$Name.start"
[IO.File]::Open($started,'CreateNew','Write','None').Dispose()
[IO.File]::WriteAllText($started,"$PID")
switch ($Name) {
    'two' {if (!(Test-Path -LiteralPath "$dir\one.done")) {throw 'Default run overlapped'}}
    'a' {Wait-Fixture {Test-Path -LiteralPath "$dir\b.done"}}
    'b' {
        Wait-Fixture {Test-Path -LiteralPath "$dir\a.start"}
        $report=Get-Content "$dir\report.json" -Raw | ConvertFrom-Json
        if ($report.Jobs -eq 3) {Wait-Fixture {Test-Path -LiteralPath "$dir\c.done"}}
    }
    'c' {Wait-Fixture {(Test-Path "$dir\a.start") -and (Test-Path "$dir\b.start")}}
    'later' {
        $prior=Get-Content "$dir\report.json" -Raw | ConvertFrom-Json
        if (!$prior.Completed) {throw 'A queued case ran before a slot was released'}
    }
    'fail' {Wait-Fixture {Test-Path -LiteralPath "$dir\drain.start"}; throw 'Intentional fixture failure'}
    'drain' {Wait-Fixture {(Get-Content "$dir\report.json" -Raw | ConvertFrom-Json).Failed -eq 1}}
    'witness' {
        # Observe, never terminate, the sleeper in a different worker's job.
        # This case must stay alive while the runner stops just that job.
        Wait-Fixture {Test-Path -LiteralPath "$dir\orphan.pid"}
        $sleeper=[Diagnostics.Process]::GetProcessById([int][IO.File]::ReadAllText("$dir\orphan.pid"))
        try {
            $null=$sleeper.Handle
            if ($sleeper.HasExited) {throw 'Sleeper exited before the timeout'}
            Wait-Fixture {(Get-Content "$dir\report.json" -Raw | ConvertFrom-Json).Failed -eq 1} 50
            if (!$sleeper.WaitForExit(3000)) {throw 'Sleeper survived timeout cleanup'}
        } finally {$sleeper.Dispose()}
    }
    'edit-log' {[IO.File]::AppendAllText("$dir\one.log",'deliberate fixture edit')}
    'edit-image' {[IO.File]::AppendAllText($RustExe,'deliberate fixture edit')}
    'edit-input' {[IO.File]::AppendAllText("$PSScriptRoot\env.ps1",'deliberate fixture edit')}
}
if ($Name.StartsWith('orphan-')) {
    if ($Name -eq 'orphan-zero') {
        # Redirecting all three streams alone does not remove the original
        # inheritable Win32 handles from a child's handle table. Only clear
        # inheritance on this disposable worker's own stdout and stderr.
        Add-Type -Name FixturePipes -Namespace RunnerTest -MemberDefinition '
            [System.Runtime.InteropServices.DllImport("kernel32")]
            public static extern System.IntPtr GetStdHandle(int which);
            [System.Runtime.InteropServices.DllImport("kernel32")]
            public static extern bool SetHandleInformation(System.IntPtr handle, int mask, int flags);'
        foreach ($which in -11,-12) {
            if (![RunnerTest.FixturePipes]::SetHandleInformation([RunnerTest.FixturePipes]::GetStdHandle($which),1,0)) {
                throw 'Could not isolate the sleeper pipes'
            }
        }
    }
    $info=[Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $info.RedirectStandardInput=$true
    # One sleeper inherits the worker's two log handles. The other keeps
    # neither, so the active job count must catch it even after both EOFs.
    $info.RedirectStandardOutput=$info.RedirectStandardError=($Name -eq 'orphan-zero')
    $info.Environment['FIXTURE_READY']="$dir\orphan.ready"
    $command='[Console]::Out.WriteLine("descendant out"); [Console]::Error.WriteLine("descendant err"); [IO.File]::WriteAllText($env:FIXTURE_READY,"ready"); [Threading.Thread]::Sleep(80000)'
    foreach ($arg in '-NoProfile','-NonInteractive','-Command',$command) {$info.ArgumentList.Add($arg)}
    $sleeper=[Diagnostics.Process]::Start($info)
    [IO.File]::WriteAllText("$dir\orphan.pid.tmp","$($sleeper.Id)")
    [IO.File]::Move("$dir\orphan.pid.tmp","$dir\orphan.pid")
    Wait-Fixture {Test-Path -LiteralPath "$dir\orphan.ready"}
    $artifact=Join-Path $dir 'case-files'
    $null=[IO.Directory]::CreateDirectory($artifact)
    [IO.File]::WriteAllText("$artifact\results.json",(@{Name=$Name;Passed=($Name -eq 'orphan-zero')}|ConvertTo-Json))
    [Console]::Out.WriteLine("Artifacts $artifact")
    [Console]::Out.WriteLine("工作进程原始输出 $Name")
    [Console]::Error.WriteLine("工作进程原始错误 $Name")
    if ($Name -eq 'orphan-error') {[Environment]::Exit(17)}
}
if ($Name.StartsWith('tree-')) {
    $info=[Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    foreach ($arg in '-NoProfile','-NonInteractive','-Command','[Threading.Thread]::Sleep(45000)') {$info.ArgumentList.Add($arg)}
    $grandchild=[Diagnostics.Process]::Start($info)
    [IO.File]::WriteAllText("$dir\$Name.pid.tmp","$PID $($grandchild.Id)")
    [IO.File]::Move("$dir\$Name.pid.tmp","$dir\$Name.pid")
    [Threading.Thread]::Sleep(45000)
}
if ($Name -eq 'a') {
    # Larger than either output pipe buffer. Both streams must be drained.
    [Console]::Out.WriteLine('甲'*70000)
    [Console]::Error.WriteLine('乙'*70000)
}
[IO.File]::WriteAllText("$dir\$Name.done","$([Diagnostics.Stopwatch]::GetTimestamp())")
Write-Output "PASS $Name 中文"
'@ | Set-Content -LiteralPath "$scripts\fixture-smoke.ps1" -Encoding utf8NoBOM

$seen=[Collections.Generic.HashSet[string]]::new()
function Invoke-RunnerFixture([string]$Title,[hashtable]$Options,[string]$Reject='',[switch]$NoPassThru,[string]$Launcher=$runner) {
    $reason=''
    try {$output=@(& $Launcher -RustExe $binary -PassThru:(!$NoPassThru) @Options 6> "$root\$Title.log")}
    catch {$reason=$_.Exception.Message}
    if (($Reject -and $reason -notmatch $Reject) -or (!$Reject -and $reason)) {throw "Unexpected $Title result ($reason)"}
    $new=@(Get-ChildItem $runs -Directory | Where-Object {!$seen.Contains($_.Name)})
    if ($new.Count -ne 1 -or !$seen.Add($new[0].Name)) {throw 'Expected one fresh run directory'}
    $dir=$new[0].FullName
    $path=Join-Path $dir 'report.json'
    $report=Get-Content -LiteralPath $path -Raw | ConvertFrom-Json -AsHashtable
    if ($report.Passed -eq [bool]$Reject -or $report.Requested -ne $Options.Only.Count -or
        $report.Completed -ne $report.Results.Count) {throw "Wrong result in $Title"}
    if (!$Reject -and (($NoPassThru -and $output.Count) -or
        (!$NoPassThru -and ($output.Count -ne 1 -or $output[0] -cne $path)))) {throw "Wrong output in $Title"}
    if ($Title.StartsWith('orphan-')) {
        $expected=if ($Options.FailFast) {"$Title,witness"} else {"$Title,witness,later"}
        $code=if ($Title -eq 'orphan-error') {17} else {0}
        $state=if ($code) {'open'} else {'closed'}
        # Windows can also put a console host in the worker's job. Verify
        # the specific sleeper by handle in witness and require a live job.
        $timeout="after 30s: active=[1-9]\d*, stdout=$state, stderr=$state"
        $row=$report.Results[0]
        $log=Join-Path $dir "$Title.log"
        $text=[IO.File]::ReadAllText($log)
        $caseFiles=Join-Path $dir 'case-files'
        $raw=Get-Content "$caseFiles\results.json" -Raw | ConvertFrom-Json
        if ($report.Failed -ne 1 -or ($report.Results.Name -join ',') -cne $expected -or
            $row.WorkerExitCode -ne $code -or $row.ExitCode -ne [math]::Max(1,$code) -or
            $row.Seconds -lt 30 -or $row.Seconds -ge 55 -or
            $row.RunnerFailure -cnotmatch $timeout -or
            $row.RunnerFailure.Contains('incomplete') -or $row.Notes -cnotcontains "Artifacts $caseFiles" -or
            $raw.Name -cne $Title -or $raw.Passed -ne ($code -eq 0) -or
            (Get-FileHash -LiteralPath $log).Hash -cne $row.LogSHA256 -or
            !$text.Contains("Runner failure (worker exit=$code) $($row.RunnerFailure)") -or
            !$text.Contains("工作进程原始输出 $Title") -or !$text.Contains("工作进程原始错误 $Title") -or
            !$text.Contains('窗口记录 · UTF-8') -or
            ($code -and (!$text.Contains('descendant out') -or !$text.Contains('descendant err'))) -or
            !(Test-Path "$dir\witness.done") -or (Test-Path "$dir\later.start") -eq $Options.FailFast) {
            throw "Lost timeout evidence or wrong cleanup in $Title"
        }
    }
    if (!$Reject) {
        $pids=foreach ($case in $report.Results) {
            $log="$dir\$($case.Name).log"
            if ((Get-FileHash $log).Hash -cne $case.LogSHA256 -or $case.ExitCode -ne 0 -or
                $case.WorkerExitCode -ne 0 -or $case.RunnerFailure -cne '' -or
                $case.Notes -cnotcontains "PASS $($case.Name) 中文" -or
                !(Get-Content -Raw $log).Contains('窗口记录 · UTF-8')) {throw "Inconsistent case $($case.Name)"}
            if ($case.Name -ceq 'a') {
                $text=[IO.File]::ReadAllText($log)
                if (!$text.Contains('甲'*70000) -or !$text.Contains('乙'*70000)) {throw 'Truncated output stream'}
            }
            Get-Content -LiteralPath "$dir\$($case.Name).start"
        }
        if (@($pids|Sort-Object -Unique).Count -ne $report.Completed) {throw 'Expected a separate process per case'}
    }
    Write-Host "PASS $Title"
    $report
}

function Test-RunnerTermination {
    # Kill only the test runner we start here, with no tree-kill option.
    # Its two already-admitted workers and their sleepers must disappear
    # when the operating system closes the runner's two job handles.
    $info=[Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $info.RedirectStandardOutput=$info.RedirectStandardError=$true
    foreach ($arg in '-NoProfile','-NonInteractive','-File',$runner,'-RustExe',$binary,'-Jobs','2','-Suite','Remote') {
        $info.ArgumentList.Add($arg)
    }
    $parent=[Diagnostics.Process]::Start($info)
    $children=[Collections.Generic.List[Diagnostics.Process]]::new()
    try {
        $stdout=$parent.StandardOutput.ReadToEndAsync()
        $stderr=$parent.StandardError.ReadToEndAsync()
        $clock=[Diagnostics.Stopwatch]::StartNew()
        do {
            if ($parent.HasExited -or $clock.Elapsed.TotalSeconds -gt 20) {throw 'The test process tree did not start'}
            [Threading.Thread]::Sleep(50)
            $dirs=@(Get-ChildItem $runs -Directory | Where-Object {!$seen.Contains($_.Name)})
        } while ($dirs.Count -ne 1 -or @(Get-ChildItem $dirs[0].FullName -Filter '*.pid' -File).Count -ne 2)
        foreach ($item in Get-ChildItem $dirs[0].FullName -Filter '*.pid' -File) {
            foreach ($number in ([IO.File]::ReadAllText($item.FullName) -split ' ')) {
                $child=[Diagnostics.Process]::GetProcessById([int]$number)
                $children.Add($child)
                $null=$child.Handle
                if ($child.HasExited -or $child.StartTime -lt $parent.StartTime) {throw 'Unexpected fixture process'}
            }
        }
        if ($children.Count -ne 4) {throw 'Expected two test workers and two sleepers'}
        $parent.Kill()
        if (!$parent.WaitForExit(10000)) {throw 'Test runner did not exit'}
        foreach ($child in $children) {
            if (!$child.WaitForExit(10000)) {throw 'Test descendant survived runner termination'}
        }
        if ((Get-Content "$($dirs[0].FullName)\report.json" -Raw | ConvertFrom-Json).Passed) {throw 'Interrupted run reported as passed'}
        Write-Host 'PASS runner termination released both isolated trees'
    } finally {
        if (!$parent.HasExited) {$parent.Kill();$null=$parent.WaitForExit(10000)}
        foreach ($child in $children) {$child.Dispose()}
        $parent.Dispose()
    }
}

$toolsBefore=$env:REVGROVE_TOOLCHAIN_ROOT
$leakBefore=$env:REVGROVE_TEST_LEAK
try {
    $env:REVGROVE_TOOLCHAIN_ROOT=$tools
    $env:REVGROVE_TEST_LEAK='must not reach a fixture'
    foreach ($limit in 0,4) {
        try {& $runner -RustExe $binary -Only 'one' -Jobs $limit;throw "Accepted invalid limit $limit"}
        catch [Management.Automation.ParameterBindingException] {}
    }
    Write-Host 'PASS rejected out-of-range worker counts'
    $serial=Invoke-RunnerFixture serial @{Only=@('two','one')} -NoPassThru
    if ($serial.Jobs -ne 1 -or ($serial.Results.Name -join ',') -cne 'one,two') {throw 'Serial default changed'}
    $two=Invoke-RunnerFixture parallel2 @{Jobs=2;Only=@('b','a','later')}
    $three=Invoke-RunnerFixture parallel3 @{Jobs=3;Only=@('c','b','a','later')}
    if ($two.Jobs -ne 2 -or $three.Jobs -ne 3 -or ($two.Results.Name -join ',') -cne 'a,b,later' -or
        ($three.Results.Name -join ',') -cne 'a,b,c,later') {throw 'Nondeterministic report order'}
    $stop=Invoke-RunnerFixture failfast @{Jobs=2;Only=@('fail','drain','later');FailFast=$true} 'Failed 1 of 2'
    $all=Invoke-RunnerFixture keepgoing @{Jobs=2;Only=@('fail','drain','later')} 'Failed 1 of 3'
    if (($stop.Results.Name -join ',') -cne 'fail,drain' -or ($all.Results.Name -join ',') -cne 'fail,drain,later') {
        throw 'Failure scheduling mismatch'
    }
    $null=Invoke-RunnerFixture changedLog @{Only=@('one','edit-log')} 'log changed'
    $null=Invoke-RunnerFixture changedImage @{Only=@('edit-image')} 'executable changed'
    $null=Invoke-RunnerFixture changedInputs @{Only=@('edit-input')} 'inputs changed'
    # Do not edit or restore a launcher file that a just-finished process
    # or scanner might still be reading. Retain the negative control too.
    $marker=Join-Path $root 'missing-marker'
    $null=New-Item -ItemType Directory -Path $marker
    foreach ($file in Get-ChildItem -LiteralPath $scripts -File) {
        if ($file.Name -ceq 'acceptance-child.ps1') {
            $original=[IO.File]::ReadAllText($file.FullName)
            [IO.File]::WriteAllText("$marker\$($file.Name)",$original.Replace('窗口记录 · UTF-8','missing marker control'))
        } else {Copy-Item -LiteralPath $file.FullName -Destination $marker}
    }
    $null=Invoke-RunnerFixture missingMarker @{Only=@('one')} 'Failed 1 of 1' -Launcher "$marker\windows-acceptance.ps1"
    # Exercise both branches with the production 30 second deadline.
    $null=Invoke-RunnerFixture orphan-error @{Jobs=2;Only=@('orphan-error','witness','later');FailFast=$false} 'Failed 1 of 3'
    $null=Invoke-RunnerFixture orphan-zero @{Jobs=2;Only=@('orphan-zero','witness','later');FailFast=$true} 'Failed 1 of 2'
    Test-RunnerTermination
    [pscustomobject]@{Passed=$true;Runs=$seen.Count+1;Fixtures=$root}
} finally {
    $env:REVGROVE_TOOLCHAIN_ROOT=$toolsBefore
    $env:REVGROVE_TEST_LEAK=$leakBefore
}
