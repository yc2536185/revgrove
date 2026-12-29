#Requires -Version 7.2
[CmdletBinding()]
param(
    [ValidateSet('Original', 'Rust', 'Both')] [string] $App = 'Original',
    [string] $OriginalExe = 'SourceGit.exe',
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $SourceRepo = (Join-Path $PSScriptRoot '..\..\SourceGit'),
    [ValidateRange(1, 50)] [int] $Runs = 5,
    [ValidateRange(1000, 60000)] [int] $SettleMs = 4000,
    [switch] $TraceGit,
    [string] $PreviousRustExe
)

# Launch only copies on a new, non-interactive desktop. Never switch desktop,
# attach by application name, send keystrokes, or read a user's preferences.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'This benchmark requires Windows.' }
if ($PreviousRustExe -and $App -ne 'Both') { throw 'Use -App Both when adding a previous Rust executable.' }

if (!('RevGroveProbe' -as [type])) {
    Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs')
}

$root = Split-Path -Parent $PSScriptRoot
$runDir = Join-Path $root ('.local\baseline\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $runDir
Write-Host "Artifacts $runDir"
$sample = Join-Path $runDir 'sg-baseline'
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
$emptyConfig = Join-Path $runDir 'empty.gitconfig'
$null = New-Item -ItemType File -Path $emptyConfig
$null = New-Item -ItemType Directory -Path (Join-Path $runDir 'home')

function New-ProbeProcess([string] $Executable, [string] $Directory) {
    $info = [Diagnostics.ProcessStartInfo]::new($Executable)
    $info.WorkingDirectory = $Directory
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = Join-Path $runDir 'home'
    $vars['GIT_CONFIG_GLOBAL'] = $emptyConfig
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    # The original avatar service uses HTTP even with auto-fetch off.
    foreach ($key in 'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY') {
        $vars[$key] = 'http://127.0.0.1:1'
    }
    $vars['NO_PROXY'] = ''
    return $info
}

function Invoke-SampleGit([string[]] $Arguments) {
    $info = New-ProbeProcess $git $runDir
    $info.RedirectStandardOutput = $true
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $output = $child.StandardOutput.ReadToEnd()
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Git exited with $($child.ExitCode)" }
        return $output.Trim()
    } finally { $child.Dispose() }
}

$source = (Resolve-Path -LiteralPath $SourceRepo).Path
$null = Invoke-SampleGit @('clone', '--quiet', '--local', '--no-hardlinks', '--no-recurse-submodules', '--', $source, $sample)
if (Test-Path -LiteralPath (Join-Path $sample '.git\objects\info\alternates')) {
    throw 'Expected a fully independent sample.'
}
# Preserve remote-tracking refs but disconnect the clone from its source.
$null = Invoke-SampleGit @('-C', $sample, 'remote', 'set-url', 'origin', (Join-Path $runDir 'offline'))
$metadata = [ordered]@{
    Git = Invoke-SampleGit @('--version')
    Head = Invoke-SampleGit @('-C', $sample, 'rev-parse', 'HEAD')
    Commits = [int](Invoke-SampleGit @('-C', $sample, 'rev-list', '--count', '--all'))
    OS = [Environment]::OSVersion.VersionString
    SettleMs = $SettleMs
    TraceGit = $TraceGit.IsPresent
    Runs = $Runs
    Apps = @{}
}

function Get-Median([double[]] $Values) {
    $values = @($Values | Sort-Object)
    return [math]::Round(($values[[int][math]::Floor(($values.Length - 1) / 2)] +
                          $values[[int][math]::Floor($values.Length / 2)]) / 2, 2)
}

function Get-GitTiming([string] $Path, [datetime] $Start) {
    $done = @{}
    $queries = @{}
    if (Test-Path -LiteralPath $Path) {
        # A short-lived submodule helper can outlive the main application.
        $file = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite')
        $reader = [IO.StreamReader]::new($file)
        try { $traceLines = $reader.ReadToEnd() -split '\r?\n' }
        finally { $reader.Dispose() }
        foreach ($line in $traceLines) {
            if ($line -notmatch '"event":"(start|exit)"') { continue }
            if (!$line.EndsWith('}')) { continue }
            $record = $line | ConvertFrom-Json
            if ($record.event -eq 'start') {
                if ($record.argv -contains 'log' -and $record.argv -like '--format=%H%x00%P*') {
                    $queries[$record.sid] = 'History'
                } elseif ($record.argv -contains 'status' -and $record.argv -like '--porcelain*') {
                    $queries[$record.sid] = 'Status'
                }
            } elseif ($record.code -eq 0 -and $queries.ContainsKey($record.sid)) {
                $key = $queries[$record.sid]
                if (!$done.ContainsKey($key)) {
                    $end = ([DateTimeOffset]$record.time).UtcDateTime
                    $done[$key] = [math]::Round(($end - $Start).TotalMilliseconds, 2)
                }
            }
        }
    }
    return $done
}

function Measure-Launch([string] $Name, [int] $Iteration) {
    $appDir = Join-Path $runDir $Name
    $data = Join-Path $appDir 'data'
    $trace = Join-Path $appDir "$Iteration.trace.jsonl"
    $timing = Join-Path $appDir "$Iteration.timings.tsv"
    $exe = Join-Path $appDir $metadata.Apps[$Name].File
    if ($Name -eq 'Original') {
        $prefs = @{
            GitInstallPath = $git
            Check4UpdatesOnStartup = $false
            EnableAutoFetch = $false
            CheckRepositoryStatusOnWelcome = $false
        }
        $prefs | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $data 'preference.json') -Encoding utf8NoBOM
    }
    $info = New-ProbeProcess $exe $appDir
    $info.Environment['REVGROVE_DATA_DIR'] = $data
    $info.Environment['REVGROVE_TIMINGS'] = $timing
    if ($TraceGit) { $info.Environment['GIT_TRACE2_EVENT'] = $trace.Replace('\', '/') }

    $probe = [RevGroveProbe]::new()
    try {
        $probe.Start($info, $sample)
        do {
            $probe.Observe()
            if ($probe.Clock.ElapsedMilliseconds -gt 20000) { throw "No main window in $Name" }
            [Threading.Thread]::Sleep(5)
        } while ($null -eq $probe.WindowMs)
        $until = $probe.WindowMs + $SettleMs
        while ($probe.Clock.ElapsedMilliseconds -lt $until) {
            [Threading.Thread]::Sleep(5)
            if ($null -eq $probe.RepoTitleMs) { $probe.Observe() }
        }
        $samples = foreach ($i in 1..5) {
            if ($i -gt 1) { [Threading.Thread]::Sleep(250) }
            $probe.Observe()
            [pscustomobject]@{
                Ms = $probe.Clock.ElapsedMilliseconds
                WorkingMiB = [math]::Round($probe.Child.WorkingSet64 / 1MB, 2)
                PrivateMiB = [math]::Round($probe.Child.PrivateMemorySize64 / 1MB, 2)
            }
        }
        $peak = [math]::Round($probe.Child.PeakWorkingSet64 / 1MB, 2)
    } finally { $probe.Dispose() }

    $gitTimes = Get-GitTiming $trace $probe.UtcStart
    $events = @{}
    if (Test-Path -LiteralPath $timing) {
        foreach ($line in [IO.File]::ReadLines($timing)) {
            if ($line -match '^([0-9.]+)\t(.+)$' -and !$events.ContainsKey($Matches[2])) {
                $events[$Matches[2]] = [double]$Matches[1]
            }
        }
    }
    [pscustomobject]@{
        App = $Name
        Iteration = $Iteration
        WindowMs = [math]::Round($probe.WindowMs, 2)
        RepoTitleMs = if ($null -ne $probe.RepoTitleMs) { [math]::Round($probe.RepoTitleMs, 2) }
        HistoryMs = $gitTimes['History']
        StatusMs = $gitTimes['Status']
        WorkingMiB = Get-Median $samples.WorkingMiB
        PrivateMiB = Get-Median $samples.PrivateMiB
        PeakWorkingMiB = $peak
        Title = $probe.Title
        Forced = $probe.Forced
        Events = $events
        Samples = $samples
    }
}

$targets = if ($PreviousRustExe) { 'Original','PreviousRust','Rust' }
    elseif ($App -eq 'Both') { 'Original', 'Rust' }
    else { $App }
$metadata.Counterbalanced=[bool]$PreviousRustExe
function Get-LaunchOrder([int] $Round) {
    # For a three-way comparison, use all six orders once per six rounds.
    # Do not include the single warmup in the timing medians.
    if (!$PreviousRustExe -or !$Round) {return $targets}
    $index=($Round-1)%6
    $direction=if ($index -lt 3) {1} else {-1}
    foreach ($step in 0..2) { $targets[($index + 3 + $direction * $step) % 3] }
}
foreach ($name in $targets) {
    $exe = switch ($name) {
        'Original' { $OriginalExe }
        'PreviousRust' { $PreviousRustExe }
        'Rust' { $RustExe }
    }
    $item = Get-Item -LiteralPath $exe
    $dest = Join-Path $runDir $name
    $null = New-Item -ItemType Directory -Path (Join-Path $dest 'data')
    Copy-Item -LiteralPath $item.FullName -Destination $dest
    if ($name -eq 'Original') {
        Get-ChildItem -LiteralPath $item.DirectoryName -File -Filter '*.dll' | Copy-Item -Destination $dest
    }
    $copy = Get-Item -LiteralPath (Join-Path $dest $item.Name)
    $metadata.Apps[$name] = @{
        File = $copy.Name
        Version = $copy.VersionInfo.ProductVersion
        SHA256 = (Get-FileHash -LiteralPath $copy.FullName).Hash
    }
}

$results = @()
foreach ($iteration in 0..$Runs) {
    foreach ($name in (Get-LaunchOrder $iteration)) {
        $row = Measure-Launch $name $iteration
        $results += $row
        $row | Select-Object App, Iteration, WindowMs, RepoTitleMs, HistoryMs, StatusMs, WorkingMiB, PrivateMiB, Forced
        @{ Metadata = $metadata; Results = $results } | ConvertTo-Json -Depth 8 |
            Set-Content -LiteralPath (Join-Path $runDir 'results.json') -Encoding utf8NoBOM
    }
}

$medians = foreach ($name in $targets) {
    $measured = @($results | Where-Object { $_.App -eq $name -and $_.Iteration -gt 0 })
    $summary = [ordered]@{ App = $name; Iteration = 'median' }
    foreach ($field in 'WindowMs', 'RepoTitleMs', 'HistoryMs', 'StatusMs', 'WorkingMiB', 'PrivateMiB', 'PeakWorkingMiB') {
        $numbers = @($measured.$field | Where-Object { $null -ne $_ })
        $summary[$field] = if ($numbers.Count -eq $Runs) { Get-Median $numbers }
    }
    $summary['Forced'] = $measured.Forced -contains $true
    $summary['MeasuredRuns'] = $measured.Count
    $events = @{}
    foreach ($event in 'window-created', 'repository-open', 'history-preview', 'history-complete', 'diff-ready') {
        $numbers = @($measured | ForEach-Object { $_.Events[$event] } | Where-Object { $null -ne $_ })
        if ($numbers.Count -eq $Runs) { $events[$event] = Get-Median $numbers }
    }
    $summary['Events'] = $events
    [pscustomobject]$summary
}
$medians | Select-Object App, Iteration, WindowMs, RepoTitleMs, HistoryMs, StatusMs, WorkingMiB, PrivateMiB, Forced
@{ Metadata = $metadata; Results = $results; Medians = @($medians) } | ConvertTo-Json -Depth 8 |
    Set-Content -LiteralPath (Join-Path $runDir 'results.json') -Encoding utf8NoBOM
