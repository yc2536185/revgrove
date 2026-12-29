#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(10, 300)] [int] $TimeoutSeconds = 90
)

# Only an isolated fixture and a private Win32 desktop are used. Do not send
# physical input, invoke Save As or alter the user's clipboard.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'This test requires Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs') }
if (![RevGroveProbe].GetMethod('Click')) { throw 'The live-layout WindowProbe is required.' }
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root ('.local\bisect-smoke\' + [guid]::NewGuid().ToString('N'))
$repo = Join-Path $dir 'sample'
$data = Join-Path $dir 'data'
$homeDir = Join-Path $dir 'home'
$template = Join-Path $dir 'template'
$null = New-Item -ItemType Directory -Path $repo, $data, $homeDir, $template
Write-Host "Artifacts $dir"
$exe = Join-Path $dir 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
$config = Join-Path $dir 'empty.gitconfig'
$null = New-Item -ItemType File -Path $config
$temporary = Join-Path $dir 'temporary'
$null = New-Item -ItemType Directory -Path $temporary

$report = [ordered]@{
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Passed = $false
    Controls = [Collections.Generic.List[string]]::new()
    Checks = [Collections.Generic.List[object]]::new()
    Frames = [Collections.Generic.List[object]]::new()
}
$cursor = @{ Lines = 0; Candidate = $null; Centers = $null }

function New-BisectProcess([string] $File) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory = $repo
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['TMP'] = $temporary
    $vars['TEMP'] = $temporary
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

function Invoke-BisectGit([string[]] $Arguments) {
    $info = New-BisectProcess $git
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


function Wait-BisectState([string] $Event, [string] $Label) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        if (Test-Path -LiteralPath $states) {
            try { $lines = [RevGroveProbe]::ReadRecords($states) } catch [IO.IOException] { $lines = @() }
            while ($cursor.Lines -lt $lines.Count) {
                $line = $lines[$cursor.Lines]
                if (!$line.EndsWith('}')) { break }
                $cursor.Lines++
                $state = $line | ConvertFrom-Json
                if ($state.event -eq 'error') { throw "Bisect read failed during $Label" }
                if ($state.event -ne $Event) { continue }
                $cursor.Candidate = if ($Event -eq 'diff') { $state } else { $null }
                $report.Checks.Add($state)
                Write-Host "$Label $Event $($state.outcome) decisions=$($state.decisions) remaining=$($state.remaining)"
                return $state
            }
        }
        [Threading.Thread]::Sleep(60)
    }
    throw "No $Event event for $Label. See $states"
}
function Read-BisectFrame([string] $Id, [bool] $InHistory) {
    if (!(Test-Path -LiteralPath $layout) -or !$probe.OwnsWindow() -or $probe.Minimized()) { return }
    $patch = $cursor.Candidate
    try {
        $view = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if ($patch) {
            # Viewing a tree or the decision history must not submit a vote,
            # undo or replay. Fail before acting on an unexpected transition.
            $lines = [RevGroveProbe]::ReadRecords($states)
            if ($lines.Count -gt $cursor.Lines) {
                $extra = $lines[$cursor.Lines] | ConvertFrom-Json
                throw "Unexpected bisect event $($extra.event) before $Id in round $Round"
            }
        }
    } catch [IO.IOException] { return }
    $box = $view[$Id]
    if (!$box -or $box.Count -ne 4 -or $box[2] -le 4 -or $box[3] -le 4) { return }
    $size = $probe.ClientSizeDips()
    if ($box[0] -lt 0 -or $box[1] -lt 0 -or $box[0] -ge $size[0] -or $box[1] -ge $size[1]) { return }
    $frame = [ordered]@{ Round=$Round; Control=$Id; Bounds=$box }
    # The version browser covers the bisect dialog. Its underlying buttons
    # can still have painted bounds, so absence of the overlay is essential.
    if ($Id -like 'revision-*') {
        if (!$view.Contains('revision-close') -or !$view.Contains('revision-entry-0')) { return }
        $frame.Panel = 'revision'
        return $frame
    }
    if ($view.Keys -cmatch '^revision-') { return }
    if (!$patch) {
        if ($Id -like 'commit-*' -and $view.Contains('bisect-close')) { return }
        return $frame
    }

    $undo = if ($patch.decisions) { 'bisect-undo' } else { 'bisect-undo-pending' }
    foreach ($key in 'bisect-history',$undo,'bisect-replay','bisect-close','bisect-end') {
        if (!$view.Contains($key) -or $view[$key][2] -le 4 -or $view[$key][3] -le 4) { return }
    }
    if ($view.Keys -cmatch '^bisect-(history|replay|good|bad|skip)-pending$') { return }
    if ($view.Contains('bisect-undo') -ne ($patch.decisions -gt 0) -or
        $view.Contains('bisect-undo-pending') -ne ($patch.decisions -eq 0)) { return }
    if ($view.Contains('bisect-view-vote-0') -ne $InHistory) { return }
    foreach ($key in 'bisect-file-0','bisect-patch-rail','bisect-tree','bisect-diff') {
        if ($view.Contains($key) -eq $InHistory) { return }
    }
    $voting = !$InHistory -and $patch.outcome -eq 'testing'
    foreach ($key in 'bisect-good','bisect-bad','bisect-skip') {
        if ($view.Contains($key) -ne $voting -or ($voting -and ($view[$key][2] -le 4 -or $view[$key][3] -le 4))) { return }
    }
    $frame.Panel = if ($InHistory) { 'history' } else { 'diff' }
    $frame.Candidate = $patch.id
    $frame.Decisions = $patch.decisions
    $frame.Outcome = $patch.outcome
    $frame.History = $view['bisect-history']
    $frame.Undo = $view[$undo]
    $frame.UndoEnabled = $patch.decisions -gt 0
    $frame.Replay = $view['bisect-replay']
    if ($voting) { $frame.Votes = @($view['bisect-good'],$view['bisect-bad'],$view['bisect-skip']) }
    return $frame
}

function Invoke-BisectButton([string] $Id, [switch] $CheckOnly, [switch] $Right, [switch] $InHistory) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    $previous = $null
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        $frame = Read-BisectFrame $Id $InHistory.IsPresent
        $snapshot = if ($frame) { $frame | ConvertTo-Json -Compress -Depth 5 }
        # Two observations must agree on the target and the entire action bar.
        # Never re-send a click in response to a late or missing event.
        if ($snapshot -and $snapshot -ceq $previous) {
            $frame.AtMs = [Math]::Round($probe.Clock.Elapsed.TotalMilliseconds,2)
            $frame.CheckOnly = $CheckOnly.IsPresent
            $report.Frames.Add($frame)
            if ($frame.Contains('History')) {
                $centers = @($frame.History[0],$frame.Undo[0],$frame.Replay[0]) -join ','
                if ($null -eq $cursor.Centers) { $cursor.Centers = $centers }
                if ($centers -cne $cursor.Centers) {
                    throw "Bisect action centers moved before $Id in round $Round ($($cursor.Centers) -> $centers)"
                }
            }
            if ($CheckOnly) { return }
            $probe.Click($frame.Bounds[0], $frame.Bounds[1], $Right.IsPresent)
            $report.Controls.Add($Id)
            [Threading.Thread]::Sleep(120)
            return
        }
        $previous = $snapshot
        [Threading.Thread]::Sleep(60)
    }
    throw "No stable, usable $Id control in round $Round. See $layout and $states"
}



function Wait-Candidate([string]$Event) {
    $result = Wait-BisectState $Event 'decision'
    $patch = Wait-BisectState 'diff' 'candidate'
    if ($patch.id -ne $result.id -or $patch.files -ne 1 -or $patch.lines -le 0) { throw 'Candidate diff did not load' }
    return $patch
}

function Get-CheckoutFingerprint {
    $state = [ordered]@{}
    foreach ($name in '.git\HEAD','.git\logs\HEAD','.git\index','.git\BISECT_LOG','.git\BISECT_HEAD','sample.txt','untracked.txt') {
        $state[$name] = (Get-FileHash -LiteralPath (Join-Path $repo $name)).Hash
    }
    $state['refs'] = Invoke-BisectGit @('for-each-ref','--format=%(refname) %(objectname)')
    return ($state | ConvertTo-Json -Compress)
}

function Invoke-BisectWindow([int]$Round) {
    $probe = [RevGroveProbe]::new()
    $layout = Join-Path $dir "$Round.layout.json"
    $states = Join-Path $dir "$Round.bisect.jsonl"
    $timing = Join-Path $dir "$Round.events.tsv"
    $cursor.Lines = 0
    $cursor.Candidate = $null
    $cursor.Centers = $null
    $info = New-BisectProcess $exe
    $info.Environment['REVGROVE_DATA_DIR'] = $data
    $info.Environment['REVGROVE_TIMINGS'] = $timing
    $info.Environment['REVGROVE_BISECT_TRACE'] = $states
    $info.Environment['REVGROVE_UI_LAYOUT'] = $layout
    try {
        $probe.Start($info,$repo,($Round -eq 3))
        $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
        do {
            $probe.Observe()
            if ($probe.Clock.Elapsed.TotalSeconds -gt $until) { throw 'No history-ready event.' }
            [Threading.Thread]::Sleep(80)
        } until ((Test-Path -LiteralPath $timing) -and ((Get-Content -LiteralPath $timing) -match '\thistory-complete$'))
        Invoke-BisectButton 'commit-8' -Right
        Invoke-BisectButton 'bisect-commit'
        $null = Wait-BisectState 'opened' 'open'
        if ($Round -eq 3) {
            Invoke-BisectButton 'bisect-start'
            $first = Wait-Candidate 'started'
            Invoke-BisectButton 'bisect-good'
            $next = Wait-Candidate 'good'
            if ($next.decisions -ne 1 -or $first.id -eq $next.id) {throw 'Missing read-only in-memory decision'}
            Invoke-BisectButton 'bisect-close'
            $null = Wait-BisectState 'closed' 'close temporary decision'
            Invoke-BisectButton 'commit-8' -Right
            Invoke-BisectButton 'bisect-commit'
            $null = Wait-BisectState 'opened' 'reopen within read-only window'
            Invoke-BisectButton 'bisect-resume'
            $resume = Wait-Candidate 'replayed'
            if ($resume.id -ne $next.id) {throw 'Missing local replay'}
            Invoke-BisectButton 'bisect-end'
            $null = Wait-BisectState 'ended' 'close read-only record'
        } elseif ($Round -eq 1) {
            Invoke-BisectButton 'bisect-start'
            $first = Wait-Candidate 'started'
            if ($first.id -ne $commits[4]) { throw 'Expected version 5 at the midpoint.' }
            Invoke-BisectButton 'bisect-tree'
            Invoke-BisectButton 'revision-entry-0' -CheckOnly
            Invoke-BisectButton 'revision-close'
            Invoke-BisectButton 'bisect-skip'
            $next = Wait-Candidate 'skip'
            if ($next.id -eq $first.id -or $next.decisions -ne 1) { throw 'Skip failed' }
            Invoke-BisectButton 'bisect-undo'
            $undo = Wait-Candidate 'undo'
            if ($undo.id -ne $first.id -or $undo.decisions) { throw 'Undo did not restore the original midpoint' }
            Invoke-BisectButton 'bisect-good'
            $good = Wait-Candidate 'good'
            Invoke-BisectButton 'bisect-history'
            Invoke-BisectButton 'bisect-view-vote-0' -InHistory -CheckOnly
            Invoke-BisectButton 'bisect-history' -InHistory
            Invoke-BisectButton 'bisect-replay'
            $resumed = Wait-Candidate 'replayed'
            if ($resumed.id -ne $good.id -or $resumed.decisions -ne 1) { throw 'Replay mismatch' }
            $report.PausedAt = $good.id
            Invoke-BisectButton 'bisect-close'
            $null = Wait-BisectState 'closed' 'pause'
        } else {
            Invoke-BisectButton 'bisect-resume'
            $current = Wait-Candidate 'replayed'
            if ($current.id -ne $report.PausedAt) { throw 'Lost the recorded candidate after restarting' }
            while ($current.outcome -eq 'testing') {
                $index = [Array]::IndexOf($commits, $current.id)
                if ($index -lt 0 -or $current.decisions -gt 6) { throw 'Unexpected candidate sequence' }
                $vote = if ($index -ge 6) { 'bad' } else { 'good' }
                Invoke-BisectButton "bisect-$vote"
                $current = Wait-Candidate $vote
            }
            if ($current.outcome -ne 'found' -or $current.id -ne $commits[6]) { throw 'Failed to locate version 7' }
            $report.Found = $current.id
            Invoke-BisectButton 'bisect-end'
            $null = Wait-BisectState 'ended' 'complete'
            Invoke-BisectButton 'commit-3' -Right
            Invoke-BisectButton 'bisect-commit'
            Invoke-BisectButton 'bisect-start'
            $null = Wait-Candidate 'started'
            foreach ($i in 1..2) {
                Invoke-BisectButton 'bisect-skip'
                $skipped = Wait-Candidate 'skip'
            }
            if ($skipped.outcome -ne 'ambiguous' -or $skipped.remaining -ne 3) { throw 'All skips must remain ambiguous.' }
            Invoke-BisectButton 'bisect-possible-1'
            $null = Wait-BisectState 'diff' 'other possible version'
            Invoke-BisectButton 'bisect-end'
            $null = Wait-BisectState 'ended' 'finish ambiguity'
        }
    } finally {
        try {
            if ($null -ne $probe.Child -and $probe.RequestClose()) {
                $null = $probe.Child.WaitForExit(30000)
                if ($probe.Child.HasExited) { $report["Exit$Round"] = $probe.Child.ExitCode }
            }
        } finally { $probe.Dispose() }
    }
    if ($probe.Forced -or $report["Exit$Round"] -ne 0) { throw "Round $Round failed to close cleanly." }
    if ((Get-CheckoutFingerprint) -cne $before) { throw 'Source repository or original bisect was modified.' }
    if (Get-ChildItem -LiteralPath $temporary -Directory -Filter 'sg-bisect-*') { throw 'Temporary bisect state leaked.' }
    # Round two includes the resumed journal and a new investigation at the
    # same window size, covering zero, one and multiple recorded decisions.
    $samples = @($report.Frames | Where-Object { $_.Round -eq $Round -and $_.Contains('History') })
    $counts = @($samples | ForEach-Object { $_.Decisions })
    if ($Round -eq 2 -and (0 -notin $counts -or 1 -notin $counts -or !($counts -gt 1))) {
        throw 'Missing zero, single or multiple decision geometry in the same window.'
    }
    Write-Host "Round $Round action centers (history, undo, replay) $($cursor.Centers) DIP in $($samples.Count) stable observations"
    if ($Round -eq 3) {
        if ((Get-FileHash -LiteralPath (Join-Path $data 'session.json')).Hash -cne $sessionBefore) {throw 'Read-only bisection wrote the normal session'}
        $report.ReadOnlyUnchanged = $true
        return
    }
    $settings = Get-Content -LiteralPath (Join-Path $data 'session.json') -Raw | ConvertFrom-Json
    if ($settings.bisections[0].ended -ne ($Round -eq 2)) {throw 'Unexpected persistent record state.'}
}

try {
    $null = Invoke-BisectGit @('init','--quiet','-b','main','.')
    if ([IO.Path]::GetFullPath((Invoke-BisectGit @('rev-parse','--show-toplevel'))) -ne $repo) { throw 'Unexpected fixture root' }
    $null = Invoke-BisectGit @('config','--local','user.name','Bisect UI')
    $null = Invoke-BisectGit @('config','--local','user.email','ui@example.invalid')
    $null = Invoke-BisectGit @('config','--local','core.autocrlf','false')
    $file = Join-Path $repo 'sample.txt'
    foreach ($n in 1..9) {
        [IO.File]::WriteAllText($file, "version $n")
        $null = Invoke-BisectGit @('add','--','sample.txt')
        $null = Invoke-BisectGit @('commit','--quiet','-m',"Revision $n")
    }
    $commits = (Invoke-BisectGit @('rev-list','--reverse','HEAD')) -split '\r?\n'
    # Deliberately leave a different native session and three kinds of edits in
    # this disposable source. The application must not touch any of them.
    $null = Invoke-BisectGit @('bisect','start','--no-checkout',$commits[7],$commits[1],'--')
    [IO.File]::WriteAllText($file,'index only')
    $null = Invoke-BisectGit @('add','--','sample.txt')
    [IO.File]::WriteAllText($file,'editor contents')
    [IO.File]::WriteAllText((Join-Path $repo 'untracked.txt'),'untracked')
    $before = Get-CheckoutFingerprint
    Invoke-BisectWindow 1
    Invoke-BisectWindow 2
    $sessionBefore=(Get-FileHash -LiteralPath (Join-Path $data 'session.json')).Hash
    Invoke-BisectWindow 3
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
}
Write-Host "PASS $($report.Checks.Count) private desktop events and unchanged source checkout"
