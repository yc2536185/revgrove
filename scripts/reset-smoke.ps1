#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Soft','Mixed','Keep','Stale')][string] $Case = 'All',
    [ValidateRange(10,300)] [int] $TimeoutSeconds = 90
)

# Only generated repositories on a private Windows desktop. No interactive
# repository path and no global mouse, keyboard, clipboard or profile changes.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Windows is required.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs') }
$root = Split-Path -Parent $PSScriptRoot
$base = Join-Path $root ('.local\reset-smoke\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $base
Write-Host "Artifacts $base"
$exe = Join-Path $base 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source

function New-ResetProcess([string] $File) {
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
    $vars['GIT_CONFIG_GLOBAL'] = $config
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    return $info
}

function Invoke-ResetGit([string[]] $Arguments) {
    $info = New-ResetProcess $git
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $output = $child.StandardOutput.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Fixture Git failed ($($child.ExitCode))" }
        return $output.GetAwaiter().GetResult().Trim()
    } finally { $child.Dispose() }
}

# Every fixture has a fresh timing file. Extend the allowed sequence only
# after dispatching the corresponding click. A repeated completion, rejection
# or early write must fail even if a later event happens to match.
function Test-ResetEvents([string[]]$Records,[string[]]$Expected,[bool]$NeedHistory) {
    $next = 0
    $history = $false
    foreach ($record in $Records) {
        $name = $record -replace '^[^\t]*\t',''
        if ($name -ceq 'history-complete' -and $next -eq $Expected.Count) { $history = $true }
        if ($name -cnotin 'plan-ready','plan-rejected','plan-confirmed','write-ok','write-error') { continue }
        if ($next -ge $Expected.Count -or $name -cne $Expected[$next]) {
            throw "Unexpected $name at reset event $($next+1). See $timing"
        }
        $next++
    }
    return $next -eq $Expected.Count -and (!$NeedHistory -or $history)
}

function Get-ResetFrameKey($Frame,$Client,[string]$Phase) {
    # The history and its controls are also painted under a modal.
    $dialog = 'reset-soft','reset-mixed','reset-keep','plan-cancel'
    $present = @($dialog)
    $absent = @('reset-commit','plan-preview','plan-retry')
    switch ($Phase) {
        'History' { $present = 'history-search','commit-0','commit-1' }
        'Menu'    { $present = 'commit-1','reset-commit'; $absent = 'plan-preview','plan-retry' }
        'Ready'   { $present += 'plan-confirm'; $absent += 'reset-guard','text-input-ready' }
        'Keep'    { $present += 'reset-guard'; $absent += 'text-input-ready' }
        'Focused' { $present += 'reset-guard','text-input-ready' }
        'Approved' { $present += 'reset-guard','text-input-ready','plan-confirm' }
        'Success' { $present = 'history-search','commit-0' }
        'Stale'   { $present += 'reset-guard','plan-retry'; $absent = 'reset-commit','plan-preview','plan-confirm' }
        default   { throw "Unknown reset phase $Phase" }
    }
    if ($Phase -in 'History','Menu','Success') {
        $absent += $dialog + @('reset-guard','plan-confirm')
    }
    if ($Phase -in 'Keep','Focused' -and $Frame.Contains('reset-guard') -and $Frame.Contains('plan-confirm')) {
        throw "Keep enabled confirmation before valid approval ($Phase). See $layout"
    }
    foreach ($key in $absent) { if ($Frame.Contains($key)) { return } }
    $signature = $Client -join ','
    foreach ($key in $present) {
        $bounds = $Frame[$key]
        if (!$bounds -or $bounds.Count -ne 4 -or $bounds[2] -le 4 -or $bounds[3] -le 4 -or
            $bounds[0] -lt 0 -or $bounds[0] -ge $Client[0] -or
            $bounds[1] -lt 0 -or $bounds[1] -ge $Client[1]) { return }
        $signature += '/'+($bounds -join ',')
    }
    if ($Phase -in 'Focused','Approved') {
        # The active input handler must belong to this approval field.
        $field = $Frame['reset-guard']
        $handler = $Frame['text-input-ready']
        foreach ($axis in 0,1) {
            if ([Math]::Abs($handler[$axis]-$field[$axis]) + $handler[$axis+2]/2 -gt $field[$axis+2]/2 + 2) { return }
        }
    }
    return $signature
}

function Wait-ResetFrame([string]$Phase) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    $previous = ''
    $stable = 0
    $report.Phase = $Phase
    do {
        $probe.Observe()
        $key = $null
        if ($null -ne $probe.WindowMs -and $probe.OwnsWindow() -and
            (Test-Path -LiteralPath $timing) -and (Test-Path -LiteralPath $layout)) {
            $ready = Test-ResetEvents ([RevGroveProbe]::ReadRecords($timing)) $progress.Events.ToArray() ($Phase -in 'History','Success')
            # The probe publishes layout.json by replacement. Do not reuse
            # the previous dialog's coordinates even when control IDs match.
            $stamp = [IO.File]::GetLastWriteTimeUtc($layout).Ticks
            if ($ready -and $stamp -ne $progress.BeforeClick) {
                $frame = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
                if ($frame -and $stamp -eq [IO.File]::GetLastWriteTimeUtc($layout).Ticks) {
                    $key = Get-ResetFrameKey $frame $probe.ClientSizeDips() $Phase
                }
            }
        }
        if ($key -and $previous -ceq $key) {
            $stable++
            if ($stable -ge 2) { return @{ Frame=$frame; Stamp=$stamp } }
        } else { $stable = 0 }
        $previous = $key
        [Threading.Thread]::Sleep(70)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "Reset did not reach $Phase. See $layout and $timing"
}

function Invoke-ResetButton([string]$Id,[string]$Phase,[string[]]$Expect=@(),[switch]$Right) {
    $shot = Wait-ResetFrame $Phase
    $bounds = $shot.Frame[$Id]
    if (!$bounds) { throw "No visible control $Id in $Phase. See $layout" }
    $progress.BeforeClick = $shot.Stamp
    $probe.Click($bounds[0],$bounds[1],$Right.IsPresent)
    $report.Controls.Add($Id)
    foreach ($name in $Expect) { $progress.Events.Add($name) }
}

function Test-LocalReset([string]$Mode) {
    $dir = Join-Path $base $Mode
    $repo = Join-Path $dir 'main'
    $data = Join-Path $dir 'data'
    $homeDir = Join-Path $dir 'home'
    $template = Join-Path $dir 'empty'
    $sibling = Join-Path $dir 'other'
    $null = New-Item -ItemType Directory -Path $repo,$data,$homeDir,$template
    $config = Join-Path $dir 'empty.gitconfig'
    $null = New-Item -ItemType File -Path $config
    $layout = Join-Path $dir 'layout.json'
    $timing = Join-Path $dir 'timing.tsv'
    $trace = Join-Path $dir 'git.trace.jsonl'
    $report = [ordered]@{
        Mode = $Mode
        Passed = $false
        Controls = [Collections.Generic.List[string]]::new()
    }
    $progress = @{ Events=[Collections.Generic.List[string]]::new(); BeforeClick=0L }
    $probe = [RevGroveProbe]::new()
    try {
        $null = Invoke-ResetGit @('init','-q','-b','main','.')
        $actual = Invoke-ResetGit @('rev-parse','--show-toplevel')
        if ([IO.Path]::GetFullPath($actual) -ne $repo) { throw 'Unexpected sample repository.' }
        $null = Invoke-ResetGit @('config','--local','user.name','Reset UI')
        $null = Invoke-ResetGit @('config','--local','user.email','test@example.invalid')
        $null = Invoke-ResetGit @('config','--local','core.autocrlf','false')
        $file = Join-Path $repo '提交.txt'
        [IO.File]::WriteAllText($file,'original')
        $null = Invoke-ResetGit @('add','--','提交.txt')
        $null = Invoke-ResetGit @('commit','-qm','First')
        $target = Invoke-ResetGit @('rev-parse','HEAD')
        [IO.File]::WriteAllText($file,'new version')
        $null = Invoke-ResetGit @('commit','-qam','Second')
        $source = Invoke-ResetGit @('rev-parse','HEAD')
        $null = Invoke-ResetGit @('worktree','add','-q','-b','sibling',$sibling,'HEAD')
        [IO.File]::WriteAllText((Join-Path $sibling '提交.txt'),'sibling unsaved')
        $report.Source = $source
        $report.Target = $target

        $info = New-ResetProcess $exe
        $info.Environment['REVGROVE_DATA_DIR'] = $data
        $info.Environment['REVGROVE_TIMINGS'] = $timing
        $info.Environment['REVGROVE_UI_LAYOUT'] = $layout
        $info.Environment['GIT_TRACE2_EVENT'] = $trace.Replace('\','/')
        $probe.Start($info,$repo)
        Invoke-ResetButton 'commit-1' 'History' -Right
        Invoke-ResetButton 'reset-commit' 'Menu' -Expect 'plan-ready'
        $approval = 'Ready'
        if ($Mode -eq 'Mixed') {
            Invoke-ResetButton 'reset-mixed' 'Ready' -Expect 'plan-ready'
        } elseif ($Mode -in 'Keep','Stale') {
            Invoke-ResetButton 'reset-keep' 'Ready' -Expect 'plan-ready'
            Invoke-ResetButton 'reset-guard' 'Keep'
            $null = Wait-ResetFrame 'Focused'
            $probe.Text('NOT-A-MATCH')
            # Recheck the invalid approval before leaving the first Keep flow.
            # The intermediate Soft preview must lose the old field and focus.
            Invoke-ResetButton 'reset-soft' 'Focused' -Expect 'plan-ready'
            Invoke-ResetButton 'reset-keep' 'Ready' -Expect 'plan-ready'
            Invoke-ResetButton 'reset-guard' 'Keep'
            $null = Wait-ResetFrame 'Focused'
            $probe.Text($target.Substring(0,10))
            $approval = 'Approved'
        }

        $null = Wait-ResetFrame $approval
        if ((Invoke-ResetGit @('rev-parse','HEAD')) -ne $source -or
            (Invoke-ResetGit @('branch','--list','revgrove/recovery/*'))) {
            throw 'A read-only preview wrote a reference.'
        }
        if ($Mode -eq 'Stale') { [IO.File]::WriteAllText($file,'external edit') }
        $outcome = if ($Mode -eq 'Stale') { 'write-error' } else { 'write-ok' }
        Invoke-ResetButton 'plan-confirm' $approval -Expect 'plan-confirmed',$outcome
        if ($Mode -eq 'Stale') {
            $null = Wait-ResetFrame 'Stale'
        } else {
            $null = Wait-ResetFrame 'Success'
        }
        $head = Invoke-ResetGit @('rev-parse','HEAD')
        $index = Invoke-ResetGit @('show',':提交.txt')
        $work = [IO.File]::ReadAllText($file)
        $copies = Invoke-ResetGit @('for-each-ref','--format=%(objectname)','refs/heads/revgrove/recovery')
        $report.HeadAfter = $head
        $report.Recovery = $copies
        $report.Index = $index
        $report.Worktree = $work
        if ((Invoke-ResetGit @('rev-parse','sibling')) -ne $source -or
            [IO.File]::ReadAllText((Join-Path $sibling '提交.txt')) -ne 'sibling unsaved') {
            throw 'Sibling worktree changed.'
        }
        $resets = @(Get-Content -LiteralPath $trace | Where-Object {$_ -match '"event":"start"'} |
            ForEach-Object {$_ | ConvertFrom-Json} | Where-Object {$_.argv -contains 'reset'})
        if ($Mode -eq 'Stale') {
            if ($head -ne $source -or $work -ne 'external edit' -or $index -ne 'new version' -or $copies -or $resets.Count) {
                throw 'Stale approval wrote repository content.'
            }
        } else {
            if ($head -ne $target -or $copies -ne $source) {throw 'Incorrect HEAD or recovery branch.'}
            $expectedIndex = if ($Mode -eq 'Soft') { 'new version' } else { 'original' }
            $expectedWork = if ($Mode -eq 'Keep') { 'original' } else { 'new version' }
            if ($work -ne $expectedWork -or $index -ne $expectedIndex) { throw 'Incorrect checkout or index.' }
            $flag = '--' + $Mode.ToLowerInvariant()
            if ($resets.Count -ne 1 -or $resets[0].argv -notcontains $flag -or $resets[0].argv -contains '--hard') {
                throw 'Unexpected Git reset invocation.'
            }
        }
        if (!(Test-ResetEvents ([RevGroveProbe]::ReadRecords($timing)) $progress.Events.ToArray() ($Mode -ne 'Stale'))) {
            throw "Incomplete reset event sequence. See $timing"
        }
        $report.Passed = $true
    } finally {
        try {
            if ($null -ne $probe.Child -and $probe.RequestClose()) {
                $null = $probe.Child.WaitForExit(30000)
                if ($probe.Child.HasExited) { $report.ExitCode = $probe.Child.ExitCode }
            }
        } finally { $probe.Dispose() }
        $report.Forced = $probe.Forced
        if ($probe.Forced -or $report['ExitCode'] -ne 0) { $report.Passed = $false }
        $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $dir 'result.json') -Encoding utf8NoBOM
    }
    if (!$report.Passed) { throw "$Mode did not exit normally." }
    Write-Host "PASS $Mode"
}

foreach ($mode in 'Soft','Mixed','Keep','Stale') {
    if ($Case -eq 'All' -or $Case -eq $mode) { Test-LocalReset $mode }
}
