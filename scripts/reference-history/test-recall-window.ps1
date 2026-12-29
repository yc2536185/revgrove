#Requires -Version 7.2
# Supplementary race replay. Run outside the normal matrix on a private desktop.
# A correct target after repaint alone does not exercise the old-frame window.
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\..\target\release\revgrove.exe'),
    [ValidateRange(1,30)][int] $Rounds=3,
    [ValidateRange(5,180)][int] $TimeoutSeconds=30,
    [ValidatePattern('^[0-9A-Fa-f]{64}$')][string] $ExpectedExeSha256
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) {throw 'This probe requires Windows.'}
$scripts=Split-Path -Parent $PSScriptRoot
$root=Split-Path -Parent $scripts
. "$scripts\history-probe.ps1"
if (!('RevGroveProbe' -as [type])) {Add-Type -Path "$scripts\WindowProbe.cs"}
$tools=if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { "$root\.toolchain" }
$git=(Resolve-Path -LiteralPath "$tools\git\cmd\git.exe").ProviderPath
$pin=(Get-Content -LiteralPath "$scripts\tools.lock.json" -Raw | ConvertFrom-Json).git
if ((Get-FileHash -LiteralPath $git).Hash -ne $pin.cmdSha256 -or
    (Get-FileHash -LiteralPath "$tools\git\mingw64\bin\git.exe").Hash -ne $pin.exeSha256) {
    throw 'MinGit does not match tools.lock.json.'
}
$run=Join-Path $root ('.local\recall-window\'+[guid]::NewGuid().ToString('N'))
$repo="$run\sample"
$null=New-Item -ItemType Directory -Path $run
Write-Host "Artifacts $run"
$null=New-Item -ItemType Directory -Path $repo,"$run\home","$run\empty"
$exe="$run\revgrove.exe"
Copy-Item -LiteralPath $RustExe -Destination $exe
$sha=(Get-FileHash -LiteralPath $exe).Hash
if ($ExpectedExeSha256 -and $ExpectedExeSha256 -ne $sha) {throw 'Unexpected application SHA-256.'}

function New-RecallProcess([string]$File,[string]$HomeDir) {
    $info=[Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory=$repo
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $v=$info.Environment
    foreach ($key in @($v.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_|EMAIL$|HOME)') {$null=$v.Remove($key)}
    }
    $v['PATH']="$(Split-Path -Parent $git);$env:SystemRoot\System32;$env:SystemRoot"
    $v['HOME']=$v['USERPROFILE']=$v['APPDATA']=$v['LOCALAPPDATA']=$HomeDir
    $v['TEMP']=$v['TMP']=$HomeDir
    $v['GIT_CONFIG_GLOBAL']='NUL'
    $v['GIT_CONFIG_NOSYSTEM']=$v['GIT_ATTR_NOSYSTEM']='1'
    $v['GIT_TEMPLATE_DIR']="$run\empty"
    $v['GIT_CEILING_DIRECTORIES']=$run
    $v['GIT_TERMINAL_PROMPT']=$v['GIT_OPTIONAL_LOCKS']='0'
    $v['GIT_ALLOW_PROTOCOL']='file'
    return $info
}

function Invoke-RecallGit([string[]]$Arguments,[int]$Second=0) {
    $info=New-RecallProcess $git "$run\home"
    $v=$info.Environment
    $v['GIT_AUTHOR_NAME']=$v['GIT_COMMITTER_NAME']='Fixture'
    $v['GIT_AUTHOR_EMAIL']=$v['GIT_COMMITTER_EMAIL']='fixture@example.invalid'
    $v['GIT_AUTHOR_DATE']=$v['GIT_COMMITTER_DATE']="170000000$Second +0000"
    foreach ($arg in $Arguments) {$info.ArgumentList.Add($arg)}
    $info.RedirectStandardOutput=$true
    $child=[Diagnostics.Process]::Start($info)
    try {
        $output=$child.StandardOutput.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode) {throw "Fixture Git $($Arguments[0]) failed ($($child.ExitCode))."}
        return $output.GetAwaiter().GetResult().Trim()
    } finally { $child.Dispose() }
}

function Wait-RecallState([string]$Event,[int]$Start,[string]$Expected,[int]$Graph,[switch]$Fast) {
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $marker='"event":"'+$Event+'"'
    $poll=if ($Fast) {1} else {40}
    $visible=if ($Graph) {$Graph} else {1}
    do {
        if ([IO.File]::Exists($history)) {
            $lines=[RevGroveProbe]::ReadRecords($history)
            for (; $Start -lt $lines.Count; $Start++) {
                $line=$lines[$Start]
                if (!$line.Contains($marker)) {continue}
                if (!$line.Contains('"selected":"'+$Expected+'"') -or !$line.Contains('"graph":'+$Graph+',') -or
                    !$line.Contains('"visible":'+$visible+',')) {
                    throw "Incorrect $Event state. See $history line $($Start+1)."
                }
                return $line
            }
        }
        $probe.Observe()
        [Threading.Thread]::Sleep($poll)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "Missing $Event for $Expected. See $history."
}

function Get-RecallFrame([string]$Json) {
    $f=$Json | ConvertFrom-Json -AsHashtable
    if (!$f['open-revision'] -or !$f['commit-0']) {return 'Unknown'}
    if ($f['commit-1'] -and $f['graph-row-0'] -and !$f['history-clear']) {return 'Graph'}
    if (!$f['commit-1'] -and !$f['graph-row-0']) {
        if ($f['history-clear'] -and $f['history-locate']) {return 'Search'}
        # On Back the query and locate button can disappear while the old
        # single row is still painted, before the three-row graph arrives.
        if (!$f['history-clear'] -and !$f['history-locate']) {return 'Loading'}
    }
    return 'Unknown'
}

function Invoke-RecallControl([string]$Name) {
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $Name
    $b=([RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable)[$Name]
    $probe.Click($b[0],$b[1],$false)
}

function Wait-RecallTree([int]$Start) {
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $lines=[RevGroveProbe]::ReadRecords($trace)
        for (; $Start -lt $lines.Count; $Start++) {
            $line=$lines[$Start]
            if (!$line.Contains('"event":"start"') -or !$line.Contains('"ls-tree"')) {continue}
            $cmd=$line | ConvertFrom-Json
            if ($cmd.argv -cnotcontains 'ls-tree') {continue}
            $result.FirstTree=$cmd
            $result.TreeLine=$Start+1
            if ($cmd.argv[-1] -cne '--' -or $cmd.argv[-2] -cne "$($head)^{commit}") {
                throw "First ls-tree targeted $($cmd.argv[-2]) instead of $head. See $trace."
            }
            return
        }
        [Threading.Thread]::Sleep(40)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No ls-tree after the single file-tree click. See $trace."
}

function Test-RecallRound([int]$Number) {
    $dir=Join-Path $run "round-$Number"
    $null=New-Item -ItemType Directory -Path "$dir\home","$dir\data"
    $history="$dir\history.jsonl"
    $trace="$dir\app.trace.jsonl"
    $layout="$dir\layout.json"
    $probe=[RevGroveProbe]::new()
    $result=[ordered]@{
        Round=$Number; Passed=$false; ObservedOldFrame=$false
        SecondBack=0; TreeClicks=0; ExitCode=$null; Forced=$false
    }
    $report.Runs.Add($result)
    try {
        $info=New-RecallProcess $exe "$dir\home"
        $info.Environment['REVGROVE_DATA_DIR']="$dir\data"
        $info.Environment['REVGROVE_HISTORY_TRACE']=$history
        $info.Environment['REVGROVE_REVISION_TRACE']="$dir\revision.jsonl"
        $info.Environment['REVGROVE_UI_LAYOUT']=$layout
        $info.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
        $probe.Start($info,$repo)
        $null=Wait-RecallState 'complete' 0 $head 3
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'commit-1','graph-row-0','open-revision'
        Invoke-RecallControl 'history-search-mode'
        Invoke-RecallControl '全仓 ID'
        $cursor=[RevGroveProbe]::ReadRecords($history).Count
        Send-SgHistoryQuery $probe $layout $TimeoutSeconds $prior -IdTrace $trace
        $null=Wait-RecallState 'complete' $cursor $prior 0
        $cursor=[RevGroveProbe]::ReadRecords($history).Count
        Invoke-RecallControl 'history-locate'
        $null=Wait-RecallState 'complete' $cursor $prior 3
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'commit-1','graph-row-0' -Absent 'history-clear','history-locate'
        $cursor=[RevGroveProbe]::ReadRecords($history).Count
        Invoke-RecallControl 'history-back'
        $null=Wait-RecallState 'recalled' $cursor $prior 0
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-back','history-clear','history-locate','commit-0','open-revision' -Absent 'commit-1','graph-row-0'

        # Use the sparse frame's coordinates. Between the new selection and
        # the one click, read the raw layout only. Decode both snapshots later.
        $sparse=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $back=$sparse['history-back']
        $tree=$sparse['open-revision']
        $cursor=[RevGroveProbe]::ReadRecords($history).Count
        $gitStart=[RevGroveProbe]::ReadRecords($trace).Count
        $result.SecondBack++
        $probe.Click($back[0],$back[1],$false)
        $line=Wait-RecallState 'recalled' $cursor $head 3 -Fast
        $seen=$probe.Clock.Elapsed.TotalMilliseconds
        $before=[RevGroveProbe]::ReadShared($layout)
        $result.TreeClicks++
        $point=$probe.Clock.Elapsed.TotalMilliseconds
        $probe.Click($tree[0],$tree[1],$false)
        $after=[RevGroveProbe]::ReadShared($layout)
        $result.Recalled=$line | ConvertFrom-Json
        $result.Button=$tree
        $result.ObservedToClickMs=[math]::Round($point-$seen,3)
        [IO.File]::WriteAllText("$dir\before.json",$before)
        [IO.File]::WriteAllText("$dir\after.json",$after)
        $result.Before=Get-RecallFrame $before
        $result.After=Get-RecallFrame $after
        $result.ObservedOldFrame=$result.Before -in 'Search','Loading'
        $result.StillOldAfterClick=$result.ObservedOldFrame -and $result.After -in 'Search','Loading'
        Wait-RecallTree $gitStart
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'revision-entry-0','revision-entry-1','revision-close'
    } catch {
        $result.Failure=$_.Exception.Message
        throw
    } finally {
        try {
            if ($null -ne $probe.Child) {
                if ($probe.RequestClose()) {$null=$probe.Child.WaitForExit(10000)}
                if ($probe.Child.HasExited) {$result.ExitCode=$probe.Child.ExitCode}
            }
        } finally {
            $probe.Dispose()
            $result.Forced=$probe.Forced
        }
    }
    if ($result.Forced -or $result.ExitCode -ne 0) {throw "Window $Number did not close cleanly."}
    $result.Passed=$true
    Write-Host "Round $Number $($result.Before) -> $($result.After) ls-tree $($result.FirstTree.argv[-2])"
}

$report=[ordered]@{
    SHA256=$sha; GitCmdSHA256=$pin.cmdSha256; GitExeSHA256=$pin.exeSha256
    Requested=$Rounds; Runs=[Collections.Generic.List[object]]::new()
    Outcome='Failed'; ObservedOldFrames=0
}
try {
    $report.GitVersion=Invoke-RecallGit @('--version')
    if ($report.GitVersion -cne "git version $($pin.version)") {throw 'Git version mismatch.'}
    $null=Invoke-RecallGit @('init','-q','-b','main','.')
    if ([IO.Path]::GetFullPath((Invoke-RecallGit @('rev-parse','--show-toplevel'))) -ne $repo) {throw 'Unexpected fixture root.'}
    [IO.File]::WriteAllText("$repo\seed.txt",'base')
    $null=Invoke-RecallGit @('add','seed.txt')
    $null=Invoke-RecallGit @('commit','-qm','seed') 1
    $prior=Invoke-RecallGit @('commit-tree','HEAD^{tree}','-p','HEAD','-m','search result') 2
    $null=Invoke-RecallGit @('branch','previous',$prior)
    $null=New-Item -ItemType Directory -Path "$repo\folder"
    [IO.File]::WriteAllText("$repo\folder\file.txt",'only on main')
    $null=Invoke-RecallGit @('add','folder/file.txt')
    $null=Invoke-RecallGit @('commit','-qm','main tip') 3
    $head=Invoke-RecallGit @('rev-parse','HEAD')
    $report.Head=$head
    $report.Search=$prior
    $refs=Invoke-RecallGit @('show-ref')
    $index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
    try {
        for ($i=1; $i -le $Rounds; $i++) {Test-RecallRound $i}
    } finally {
        $report.Unchanged=(Invoke-RecallGit @('rev-parse','HEAD')) -ceq $head -and
            (Invoke-RecallGit @('show-ref')) -ceq $refs -and
            (Get-FileHash -LiteralPath "$repo\.git\index").Hash -ceq $index -and
            !(Invoke-RecallGit @('status','--porcelain=v1'))
    }
    if (!$report.Unchanged) {throw 'The application changed the fixture.'}
    $report.Outcome='NoOverlap'
    if ($report.Runs.ObservedOldFrame -contains $true) {$report.Outcome='Observed'}
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    $report.ObservedOldFrames=@($report.Runs | Where-Object {$_.ObservedOldFrame}).Count
    $report | ConvertTo-Json -Depth 9 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
}
if ($report.Outcome -eq 'NoOverlap') {
    Write-Warning 'Targets correct, but no old frame observed after recall. Race coverage is inconclusive.'
} else {
    Write-Host "Old frames observed before dispatch in $($report.ObservedOldFrames) of $Rounds rounds. All targets correct."
}
