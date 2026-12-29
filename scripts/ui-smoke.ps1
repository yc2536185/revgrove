#Requires -Version 7.2
[CmdletBinding()]
param(
    [switch] $LongPath,
    [switch] $CommitMessage,
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15, 300)] [int] $TimeoutSeconds = 120
)

# Exercise the actual GPUI click handlers on WindowProbe's private desktop.
# The repository path is never a caller argument. No physical input is sent.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'This smoke test requires Windows.' }
if (!('RevGroveProbe' -as [type])) {
    Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs')
}
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root ('.local\ui-smoke\' + [guid]::NewGuid().ToString('N'))
$repo = if ($LongPath) {
    # Require a real loose object's path to cross MAX_PATH even in a short
    # clone. Leave the repository root itself usable as a Win32 current directory.
    $leaf='跨项目工作树与窗口布局验证 - '+('nested-'*6)+'project'
    while ((Join-Path $dir $leaf).Length -lt 223) { $leaf+='-nested' }
    Join-Path $dir $leaf
} else { Join-Path $dir 'sample' }
$data = Join-Path $dir 'data'
$homeDir = Join-Path $dir 'home'
$template = Join-Path $dir 'empty-template'
$null = New-Item -ItemType Directory -Path $repo, $data, $homeDir, $template
Write-Host "Artifacts $dir"
$exe = Join-Path $dir 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
$gitConfig = Join-Path $dir 'empty.gitconfig'
$null = New-Item -ItemType File -Path $gitConfig
$layout = Join-Path $dir 'layout.json'
$timing = Join-Path $dir 'timings.tsv'
$trace = Join-Path $dir 'app.trace.jsonl'
$tracked = Join-Path $repo 'tracked.txt'
$before = "original" + [char]10
$after = $before + 'changed via fixture' + [char]10
$report = [ordered]@{
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Repository = $repo
    Passed = $false
    StageVerified = $false
    Clicks = [ordered]@{}
}

function New-FixtureProcess([string] $File) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory = $repo
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['GIT_CEILING_DIRECTORIES'] = $dir
    $vars['GIT_CONFIG_GLOBAL'] = $gitConfig
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    return $info
}

function Invoke-FixtureGit([string[]] $Arguments) {
    $info = New-FixtureProcess $git
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    # Fixture creation and independent assertions use Git directly. Match
    # the client's per-command Windows policy without modifying any config.
    if ($LongPath) {
        $info.ArgumentList.Add('-c')
        $info.ArgumentList.Add('core.longpaths=true')
    }
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $output = $child.StandardOutput.ReadToEnd()
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Fixture Git exited with $($child.ExitCode)" }
        return $output
    } finally { $child.Dispose() }
}

function Get-FixtureStatus {
    return (Invoke-FixtureGit @('--no-optional-locks', 'status', '--porcelain=v1', '--untracked-files=all')).TrimEnd()
}

function Wait-UiEvent([string] $Event, [int] $Count) {
    $deadline = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline) {
        $probe.Observe()
        if ($null -ne $probe.RepoTitleMs -and (Test-Path -LiteralPath $timing)) {
            try { $lines = [RevGroveProbe]::ReadRecords($timing) } catch [IO.IOException] { $lines = @() }
            if ($lines -match '\t(error |write-error)') { throw "Application error in $timing" }
            if (@($lines -match "\t$Event$").Count -ge $Count) {
                [Threading.Thread]::Sleep(500)
                return
            }
        }
        [Threading.Thread]::Sleep(100)
    }
    throw "No $Event occurrence $Count within $TimeoutSeconds seconds. See $timing"
}

function Invoke-Button([string] $Name, [string] $Id) {
    $deadline = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline) {
        $probe.Observe()
        if (Test-Path -LiteralPath $layout) {
            try { $c = ([RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable)[$Id] }
            catch [IO.IOException] { $c = $null }
            if ($null -ne $c -and $c.Count -eq 4 -and $c[2] -gt 4 -and $c[3] -gt 4) {
                $probe.Click($c[0], $c[1], $false)
                $report.Clicks[$Name] = $c
                Write-Host "$Name $Id $c"
                return
            }
        }
        Start-Sleep -Milliseconds 80
    }
    throw "Missing visible control $Id"
}

$probe = [RevGroveProbe]::new()
$observed = $false
try {
    $null = Invoke-FixtureGit @('init', '--quiet', '-b', 'main', '.')
    $actual = (Invoke-FixtureGit @('rev-parse', '--show-toplevel')).Trim()
    if ([IO.Path]::GetFullPath($actual) -ne $repo -or (Invoke-FixtureGit @('remote')).Trim()) {
        throw 'Expected an independent local fixture without remotes.'
    }
    [IO.File]::WriteAllText($tracked, $before)
    $null = Invoke-FixtureGit @('add', '--', 'tracked.txt')
    if ($LongPath) {
        $oid=(Invoke-FixtureGit @('rev-parse',':tracked.txt')).Trim()
        if ($oid -cnotmatch '^[a-f0-9]{40}$'){throw 'Missing fixture object ID'}
        $object=Join-Path $repo ('.git\objects\'+$oid.Substring(0,2)+'\'+$oid.Substring(2))
        if ($object.Length -le 260 -or ![IO.File]::Exists($object)){throw 'Long-path fixture did not create a loose object beyond 260 characters'}
        $report.RepositoryLength=$repo.Length
        $report.ObjectPathLength=$object.Length
        Write-Host "Verified $($repo.Length) character checkout and $($object.Length) character loose object"
    }
    $null = Invoke-FixtureGit @('-c', 'user.name=Smoke', '-c', 'user.email=smoke@example.invalid',
        'commit', '--quiet', '--no-gpg-sign', '-m', 'Initial fixture')
    if ($CommitMessage) {
        $null=Invoke-FixtureGit @('config','--local','user.name','Smoke')
        $null=Invoke-FixtureGit @('config','--local','user.email','smoke@example.invalid')
    }
    $report.HeadBefore = (Invoke-FixtureGit @('rev-parse', 'HEAD')).Trim()
    [IO.File]::WriteAllText($tracked, $after)
    # From this point all Git calls by the test script are read-only.
    $report.Before = Get-FixtureStatus
    if ($report.Before -cne ' M tracked.txt') { throw 'Unexpected starting status.' }

    $info = New-FixtureProcess $exe
    $info.Environment['REVGROVE_DATA_DIR'] = $data
    $info.Environment['REVGROVE_TIMINGS'] = $timing
    $info.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $info.Environment['GIT_TRACE2_EVENT'] = $trace.Replace('\', '/')
    $probe.Start($info, $repo)
    # Process.GetProcessById initially has only a PID. Hold the handle until
    # after WaitForExit so ExitCode remains readable once the process is gone.
    $null = $probe.Child.Handle
    Wait-UiEvent 'history-complete' 1
    Wait-UiEvent 'diff-ready' 1
    $observed = $true
    Invoke-Button 'LocalChanges' 'local'
    Wait-UiEvent 'local-open' 1
    Wait-UiEvent 'diff-ready' 2
    Invoke-Button 'StageFile' '暂存文件'
    Wait-UiEvent 'stage-file-dialog' 1
    $report.BeforeConfirm = Get-FixtureStatus
    if ($report.BeforeConfirm -cne $report.Before -or (Invoke-FixtureGit @('show', ':tracked.txt')) -cne $before) {
        throw 'The index changed before confirmation.'
    }

    $report.ConfirmUtc = [datetime]::UtcNow
    Invoke-Button 'ConfirmStage' 'run-action'
    Wait-UiEvent 'stage-file-confirmed' 1
    Wait-UiEvent 'write-ok' 1
    Wait-UiEvent 'repository-open' 2
    Wait-UiEvent 'history-complete' 2
    $report.After = Get-FixtureStatus
    $report.HeadAfter = (Invoke-FixtureGit @('rev-parse', 'HEAD')).Trim()
    $report.IndexMatches = (Invoke-FixtureGit @('show', ':tracked.txt')) -ceq $after
    $report.WorktreeUnchanged = [IO.File]::ReadAllText($tracked) -ceq $after
    $report.HeadUnchanged = $report.HeadBefore -ceq $report.HeadAfter
    $traceLines = Get-Content -LiteralPath $trace
    $adds = @($traceLines | Where-Object { $_ -match '"event":"start"' } |
        ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.argv -contains 'add' })
    if ($adds.Count -ne 1 -or $adds[0].argv[-1] -cne 'tracked.txt' -or
        ([DateTimeOffset]$adds[0].time).UtcDateTime -lt $report.ConfirmUtc) {
        throw 'Expected exactly one application git add for tracked.txt after confirmation.'
    }
    $report.AppGitAdd = $adds[0].argv
    if ($report.After -cne 'M  tracked.txt' -or !$report.IndexMatches -or
        !$report.WorktreeUnchanged -or !$report.HeadUnchanged) {
        throw 'Staging postconditions failed.'
    }
    if ($CommitMessage) {
        $title='修正窗口与工作树交互'
        $body='Preserve UTF-8 · 输入验证'
        Invoke-Button 'OpenCommit' '提交已暂存的修改'
        Start-Sleep -Milliseconds 700
        $probe.Text($title)
        $probe.Key(13)
        $probe.Key(13)
        $probe.Text($body)
        Start-Sleep -Milliseconds 200
        Invoke-Button 'CloseDraft' 'cancel-action'
        Start-Sleep -Milliseconds 400
        if ((Invoke-FixtureGit @('rev-parse','HEAD')).Trim() -ne $report.HeadBefore) {throw 'Draft unexpectedly wrote a commit'}
        Invoke-Button 'RestoreDraft' '提交已暂存的修改'
        Start-Sleep -Milliseconds 500
        Invoke-Button 'ConfirmCommit' 'run-action'
        Wait-UiEvent 'write-ok' 2
        Wait-UiEvent 'history-complete' 3
        $report.Message=(Invoke-FixtureGit @('log','-1','--format=%B')).TrimEnd()
        if ($report.Message -cne "$title`n`n$body" -or (Get-FixtureStatus).Length -ne 0 -or
            (Invoke-FixtureGit @('rev-parse','HEAD^')).Trim() -ne $report.HeadBefore) {
            throw "Commit message or parent mismatch. Received [$($report.Message)]"
        }
        $report.CommitVerified=$true
    }
    $report.StageVerified = $true
    Write-Host "Staging verified. Closing test PID $($probe.Child.Id)"
} finally {
    try {
        if ($observed) {
            $closing = [Diagnostics.Stopwatch]::StartNew()
            $report.CloseRequested = $probe.RequestClose()
            if (!$probe.Child.WaitForExit(20000)) {
                $report.WindowAfter20s = $probe.OwnsWindow()
                $null = $probe.Child.WaitForExit(100000)
            }
            $report.ShutdownMs = $closing.ElapsedMilliseconds
            if ($probe.Child.HasExited) {
                $report.ExitCode = $probe.Child.ExitCode
                $report.Passed = $report.StageVerified -and $report.CloseRequested -and $report.ExitCode -eq 0
            }
        }
    } finally { $probe.Dispose() }
    $report.Forced = $probe.Forced
    if ($probe.Forced) { $report.Passed = $false }
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
}
if (!$report.Passed) { throw 'The smoke test process did not close normally.' }
$report | ConvertTo-Json -Depth 5
