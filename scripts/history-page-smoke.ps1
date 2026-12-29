#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Ordinary','ReadOnly')] [string] $Case = 'All',
    [ValidateRange(10,180)] [int] $TimeoutSeconds = 45
)

# Real private windows, synthetic linear history. Only post unmodified keys to
# WindowProbe's own child. No desktop capture, global input or clipboard access.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Requires Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path "$PSScriptRoot\WindowProbe.cs" }
. "$PSScriptRoot\history-probe.ps1"
$root = Split-Path $PSScriptRoot
$tools = if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $root '.toolchain' }
$git = Join-Path $tools 'git\cmd\git.exe'
$run = Join-Path $root ('.local\history-page-smoke\' + [guid]::NewGuid().ToString('N'))
$repo = Join-Path $run '中文 历史'
$null = New-Item -ItemType Directory -Path $repo,"$run\home","$run\empty"
$null = New-Item -ItemType File -Path "$run\empty.gitconfig"
$exe = Join-Path $run 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
Write-Host "Artifacts $run"

function New-PageProcess([string] $File) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory = $repo
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(REVGROVE_|SG_|SOURCEGIT_|GIT_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['PATH'] = "$(Split-Path $git);$env:SystemRoot\System32;$env:SystemRoot"
    $vars['HOME'] = "$run\home"
    $vars['USERPROFILE'] = "$run\home"
    $vars['GIT_CONFIG_GLOBAL'] = "$run\empty.gitconfig"
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = "$run\empty"
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    $vars['GIT_CEILING_DIRECTORIES'] = $run
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    return $info
}

function Invoke-PageGit([string[]] $Arguments, [string] $InputText='') {
    $info = New-PageProcess $git
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardInput = $InputText.Length -gt 0
    $child = [Diagnostics.Process]::Start($info)
    try {
        $result = $child.StandardOutput.ReadToEndAsync()
        if ($InputText) {
            $bytes = [Text.Encoding]::UTF8.GetBytes($InputText)
            $child.StandardInput.BaseStream.Write($bytes,0,$bytes.Length)
            $child.StandardInput.Close()
        }
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Fixture Git failed for $($Arguments[0])" }
        return $result.GetAwaiter().GetResult().Trim()
    } finally { $child.Dispose() }
}

function Get-PageFrame([string[]] $Present, [string[]] $Absent=@(), [switch] $Diff, [string] $TopRow='') {
    $deadline = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    $last = ''
    do {
        $probe.Observe()
        $prior = $last
        $last = ''
        try {
            $f = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
            $ids = $Present
            if ($Diff) {
                $cells = @($f.Keys | Where-Object { $_ -match '^diff-cell-\d+$' -and $f[$_][3] -gt 10 } | Sort-Object)
                if (!$cells.Count) { Start-Sleep -Milliseconds 60; continue }
                $ids = $Present + $cells[-1]
                $f['sample-cell'] = $f[$cells[-1]]
            }
            $ready = $true
            $boxes = foreach ($name in $ids) {
                $b = $f[$name]
                if (!$b -or $b[2] -le 4 -or $b[3] -le 4) { $ready = $false; break }
                $name
                $b
            }
            foreach ($name in $Absent) { if ($f.Contains($name)) { $ready = $false } }
            if ($ready -and $TopRow) {
                $item = $f[$TopRow]
                $rail = $f['rail-history']
                $ready = [math]::Abs($item[1] - $item[3]/2 - ($rail[1] - $rail[3]/2)) -le 2
            }
            if ($ready) {
                $last = $boxes -join ','
                if ($last -ceq $prior) { return $f }
            }
        } catch [IO.IOException] {}
        Start-Sleep -Milliseconds 60
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline)
    throw "No stable layout for [$Present] without [$Absent]. See $layout"
}

function Invoke-PageClick([string] $Id) {
    $b = (Get-PageFrame @($Id))[$Id]
    $probe.Click($b[0],$b[1],$false)
}

function Get-PageVisits {
    foreach ($line in [RevGroveProbe]::ReadRecords($states)) {
        $row = $line | ConvertFrom-Json
        if ($row.event -ceq 'visit') { $row }
    }
}

function Wait-PageRows([string] $Event, [int[]] $Rows) {
    $deadline = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        if (Test-Path -LiteralPath $states) {
            $lines = [RevGroveProbe]::ReadRecords($states)
            for ($i=$lines.Count-1; $i -ge 0; $i--) {
                $state = $lines[$i] | ConvertFrom-Json
                if ($state.event -cne $Event) { continue }
                if ($state.visible -eq $Rows.Count -and $state.first -ceq $oids[$Rows[0]] -and
                    $state.last -ceq $oids[$Rows[-1]]) { return }
                break
            }
        }
        Start-Sleep -Milliseconds 60
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline)
    throw "Expected $($Rows.Count) rows after $Event. See $states"
}

function Assert-PageMove([int] $Key, [int] $Index, [switch] $AtTop) {
    $before = @(Get-PageVisits).Count
    $id = "commit-$Index"
    if ($Key) { $probe.Key($Key) } else { Invoke-PageClick $id }
    $deadline = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        $after = @(Get-PageVisits)
        if ($after.Count -gt $before) { break }
        Start-Sleep -Milliseconds 50
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline)
    if ($after.Count -ne $before + 1 -or $after[-1].selected -cne $oids[$Index] -or $after[-1].base) {
        throw "Expected one fresh visit to row $Index after key $Key. See $states"
    }
    $topRow = if ($AtTop) { $id } else { '' }
    $f = Get-PageFrame @($id,'rail-history') -TopRow $topRow
    $rail = $f['rail-history']
    $row = $f[$id]
    $top = $row[1] - $row[3]/2 - ($rail[1] - $rail[3]/2)
    if ($top -lt -2 -or $top + $row[3] -gt $rail[3] + 2 -or ($AtTop -and [math]::Abs($top) -gt 2)) {
        throw "Unexpected painted position for $id at $top of $($rail[3])"
    }
    $report.Moves.Add([ordered]@{ Key=$Key; Row=$Index; Selected=$after[-1].selected; Bounds=$row; Rail=$rail })
}

function Assert-PageStays([string] $Reason, [int] $Key, [string[]] $Present, [string[]] $Absent=@()) {
    $null = Get-PageFrame $Present $Absent
    $before = @(Get-PageVisits).Count
    $probe.Key($Key)
    Start-Sleep -Milliseconds 300
    $null = Get-PageFrame $Present $Absent
    if (@(Get-PageVisits).Count -ne $before) { throw "History moved during $Reason" }
    $report.Guards.Add($Reason)
}

function Get-PageStep([int] $Height, [int] $First, [int] $Second) {
    Get-SgHistoryPageStep $probe $layout $TimeoutSeconds $Height $First $Second
}

function Test-HistoryPage([string] $Mode) {
    $dir = Join-Path $run $Mode
    $null = New-Item -ItemType Directory -Path "$dir\data"
    $layout = Join-Path $dir 'layout.json'
    $states = Join-Path $dir 'history.jsonl'
    $report = [ordered]@{
        Mode=$Mode; SHA256=(Get-FileHash -LiteralPath $exe).Hash; Passed=$false
        Moves=[Collections.Generic.List[object]]::new()
        Guards=[Collections.Generic.List[string]]::new()
    }
    $probe = [RevGroveProbe]::new()
    try {
        $info = New-PageProcess $exe
        $info.Environment['REVGROVE_UI_LAYOUT'] = $layout
        $info.Environment['REVGROVE_HISTORY_TRACE'] = $states
        $info.Environment['REVGROVE_DATA_DIR'] = "$dir\data"
        $info.Environment['REVGROVE_TIMINGS'] = "$dir\timing.tsv"
        $probe.Start($info,$repo,($Mode -eq 'ReadOnly'))
        Wait-PageRows 'complete' (0..107)
        $null = Get-PageFrame @('history-select','rail-history','commit-0','commit-1','graph-row-1')
        if ($probe.Title.Contains('只读') -ne ($Mode -eq 'ReadOnly')) { throw 'Unexpected application mode.' }
        $small = Get-PageStep 620 0 1
        Assert-PageMove 0 1
        Assert-PageMove 33 0 -AtTop
        Assert-PageStays 'first row' 33 @('commit-0','graph-row-0')
        Assert-PageMove 34 $small -AtTop
        Assert-PageMove 33 0 -AtTop
        Invoke-PageClick 'history-focus'
        $null = Get-PageFrame @('history-restore','commit-0','commit-1') @('history-focus')
        $large = Get-PageStep 992 0 1
        if ($large -le $small) { throw 'A taller viewport must fit a larger page.' }
        Assert-PageMove 0 1
        Assert-PageMove 33 0 -AtTop
        Assert-PageMove 34 $large -AtTop
        Assert-PageMove 33 0 -AtTop
        Assert-PageMove 40 1
        Assert-PageMove 38 0
        Invoke-PageClick 'history-restore'
        $null = Get-PageFrame @('history-focus','diff-first-change') @('history-restore')
        Assert-PageMove 0 1
        $cell = (Get-PageFrame @('file-0','diff-first-change') -Diff)['sample-cell']
        $probe.Click($cell[0],$cell[1],$false)
        Assert-PageStays 'Diff body' 34 @('file-0','commit-1')
        Assert-PageMove 0 1
        Invoke-PageClick 'history-columns'
        Assert-PageStays 'history menu' 34 @('history-options-close','commit-1')
        Invoke-PageClick 'history-options-close'
        Invoke-PageClick 'history-select'
        Assert-PageStays 'multi-selection' 34 @('history-mark-done','history-mark-count-1')
        Invoke-PageClick 'history-mark-done'
        Invoke-PageClick 'local'
        Assert-PageStays 'local changes' 34 @('history','local') @('rail-history')
        Invoke-PageClick 'history'
        Invoke-PageClick 'history-search-mode'
        Invoke-PageClick '已加载'
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-search' -Focused 'history-search'
        Assert-PageStays 'search field' 34 @('history-search','text-input-ready')
        Send-SgHistoryQuery $probe $layout $TimeoutSeconds 'zxqpage'
        Wait-PageRows 'filtered' $sparse
        $null = Get-PageFrame @('history-clear','commit-1','commit-7') @('graph-row-1','commit-2')
        $step = Get-PageStep 620 1 7
        Assert-PageMove 0 1 -AtTop
        $pos = 0
        while ($pos -lt $sparse.Count - 1) {
            $pos = [math]::Min($sparse.Count-1,$pos+$step)
            Assert-PageMove 34 $sparse[$pos]
        }
        Assert-PageStays 'last filtered row' 34 @("commit-$($sparse[-1])",'history-clear')
        Assert-PageMove 33 $sparse[[math]::Max(0,$pos-$step)]
        $report.Checked = $true
    } catch {
        $report.Failure = $_.Exception.Message
        throw
    } finally {
        try {
            if ($null -ne $probe.Child) {
                $report.Close = $probe.CloseAndMeasure($false)
                if ($report['Checked'] -and $report.Close.Passed -and $report.Close.Requested) {
                    if ((Invoke-PageGit @('status','--porcelain')) -or (Invoke-PageGit @('show-ref','--head')) -cne $refs) {
                        throw "Fixture changed in $Mode."
                    }
                    $report.Passed = $true
                }
            }
        } finally {
            $probe.Dispose()
            $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath "$dir\results.json" -Encoding utf8NoBOM
        }
    }
    if (!$report.Passed) { throw "Unconfirmed exit for $Mode. See $dir" }
    Write-Host "PASS $Mode $($report.Moves.Count) moves, $($report.Guards.Count) guards"
}

$null = Invoke-PageGit @('init','-q','-b','main','.')
$stream = [Text.StringBuilder]::new()
$sparse = @(1..107 | Where-Object { $_ % 6 -eq 1 })
for ($row=107; $row -ge 0; $row--) {
    $title = if ($row -in $sparse) { "zxqpage $row" } else { "other $row" }
    $text = "sample $row"
    $null = $stream.AppendLine('commit refs/heads/main')
    $null = $stream.AppendLine("committer Fixture <page@example.invalid> $(1700000107-$row) +0000")
    $null = $stream.AppendLine("data $($title.Length)").AppendLine($title)
    $null = $stream.AppendLine('M 100644 inline sample.txt').AppendLine("data $($text.Length)").AppendLine($text)
    $null = $stream.AppendLine()
}
$null = Invoke-PageGit @('fast-import','--quiet') ($stream.ToString().Replace([Environment]::NewLine,[string][char]10))
$null = Invoke-PageGit @('reset','--hard','--quiet','HEAD')
$oids = (Invoke-PageGit @('rev-list','HEAD')) -split '\r?\n'
if ($oids.Count -ne 108) { throw 'Unexpected synthetic history length.' }
$refs = Invoke-PageGit @('show-ref','--head')
foreach ($mode in 'Ordinary','ReadOnly') {
    if ($Case -eq 'All' -or $Case -eq $mode) { Test-HistoryPage $mode }
}
