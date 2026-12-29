#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Pick','Revert','Conflict','Stale','ReadOnly')][string] $Case = 'All',
    [ValidateRange(10,300)] [int] $TimeoutSeconds = 90
)

# Only generated repositories on a private Windows desktop. No interactive
# repository path and no global mouse, keyboard, clipboard or profile changes.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Windows is required.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs') }
$root = Split-Path -Parent $PSScriptRoot
$base = Join-Path $root ('.local\group-replay-smoke\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $base
Write-Host "Artifacts $base"
$exe = Join-Path $base 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source

function New-GroupReplayProcess([string] $File) {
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

function Invoke-GroupReplayGit([string[]] $Arguments) {
    $info = New-GroupReplayProcess $git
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

function Wait-GroupReplayEvent([string]$Event, [int]$Count=1) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        if (Test-Path -LiteralPath $timing) {
            $matches = @([RevGroveProbe]::ReadRecords($timing) -match "\t$Event$")
            if ($matches.Count -ge $Count) {
                [Threading.Thread]::Sleep(140)
                return
            }
        }
        [Threading.Thread]::Sleep(80)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No $Event occurrence $Count. See $timing"
}

function Read-GroupReplayLayout {
    if (Test-Path -LiteralPath $layout) {
        try {return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable} catch [IO.IOException] {}
    }
    return @{}
}

function Invoke-GroupReplayButton([string]$Id, [switch]$Right) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        $bounds = (Read-GroupReplayLayout)[$Id]
        if ($bounds -and $bounds[2] -gt 4 -and $bounds[3] -gt 4) {
            $probe.Click($bounds[0], $bounds[1], $Right.IsPresent)
            $report.Controls.Add($Id)
            [Threading.Thread]::Sleep(145)
            return
        }
        [Threading.Thread]::Sleep(65)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No visible control $Id. See $layout"
}


function Wait-GroupReplayState([string]$Event) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        if (Test-Path -LiteralPath $state) {
            try { $rows=[RevGroveProbe]::ReadRecords($state) } catch [IO.IOException] { $rows=@() }
            while ($cursor.Line -lt $rows.Count) {
                $row=$rows[$cursor.Line]
                if (!$row.EndsWith('}')) {break}
                $cursor.Line++
                $entry=$row|ConvertFrom-Json
                if ($entry.event -eq $Event) {
                    $report.Events.Add($entry)
                    Write-Host "$Mode $Event count=$($entry.count)"
                    [Threading.Thread]::Sleep(150)
                    return $entry
                }
                if ($entry.event -in 'rejected','stopped') {throw "Unexpected $($entry.event) in $Mode, see $state"}
            }
        }
        [Threading.Thread]::Sleep(80)
    }
    throw "Timed out waiting for $Event in $state"
}

function Get-GroupReplaySnapshot {
    $objects=Get-ChildItem -LiteralPath "$repo\.git\objects" -File -Recurse | Sort-Object FullName | ForEach-Object {$_.FullName}
    $snapshot=[ordered]@{
        Objects=$objects
        Head=Invoke-GroupReplayGit @('rev-parse','HEAD')
        Index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
        Refs=Invoke-GroupReplayGit @('show-ref')
        Log=Invoke-GroupReplayGit @('reflog','show','--format=%H','HEAD')
    }
    return ($snapshot|ConvertTo-Json -Compress)
}

function Test-LocalGroupReplay([string]$Mode) {
    $dir=Join-Path $base $Mode
    $repo=Join-Path $dir 'main'
    $data=Join-Path $dir 'data'
    $template=Join-Path $dir 'empty'
    $homeDir=Join-Path $dir 'home'
    $tempDir=Join-Path $root ('target\trial-'+[guid]::NewGuid().ToString('N'))
    $null=New-Item -ItemType Directory -Path $repo,$homeDir,$data,$template,$tempDir
    $config=Join-Path $dir 'empty.gitconfig'
    $null=New-Item -ItemType File -Path $config
    $layout=Join-Path $dir 'layout.json'
    $timing=Join-Path $dir 'events.tsv'
    $state=Join-Path $dir 'group-replay.jsonl'
    $cursor=@{Line=0}
    $report=[ordered]@{
        Mode=$Mode
        Passed=$false
        Events=[Collections.Generic.List[object]]::new()
        Controls=[Collections.Generic.List[string]]::new()
        SHA256=(Get-FileHash -LiteralPath $exe).Hash
    }
    $probe=[RevGroveProbe]::new()
    try {
        $null=Invoke-GroupReplayGit @('init','-q','-b','main','.')
        if ([IO.Path]::GetFullPath((Invoke-GroupReplayGit @('rev-parse','--show-toplevel'))) -ne $repo) {
            throw 'Unexpected fixture root.'
        }
        $null=Invoke-GroupReplayGit @('config','--local','user.name','GroupReplay UI')
        $null=Invoke-GroupReplayGit @('config','--local','user.email','review@example.invalid')
        $null=Invoke-GroupReplayGit @('config','--local','core.autocrlf','false')
        $seed=Join-Path $repo 'seed.txt'
        [IO.File]::WriteAllText($seed,'original')
        $null=Invoke-GroupReplayGit @('add','seed.txt')
        $null=Invoke-GroupReplayGit @('commit','-qm','Initial')
        $baseId=Invoke-GroupReplayGit @('rev-parse','HEAD')
        $null=Invoke-GroupReplayGit @('switch','-qc','topic')
        $added=Join-Path $repo '依赖 [x].txt'
        [IO.File]::WriteAllText($added,'first')
        $null=Invoke-GroupReplayGit @('add','-A')
        $null=Invoke-GroupReplayGit @('commit','-qm','第一步','--author=First <first@example.invalid>')
        $first=Invoke-GroupReplayGit @('rev-parse','HEAD')
        [IO.File]::WriteAllText($seed,'second')
        $null=Invoke-GroupReplayGit @('add','-A')
        $null=Invoke-GroupReplayGit @('commit','-qm','第二步')
        $second=Invoke-GroupReplayGit @('rev-parse','HEAD')
        $null=Invoke-GroupReplayGit @('tag','source-unchanged')
        if ($Mode -ne 'Revert') {$null=Invoke-GroupReplayGit @('switch','-q','main')}
        if ($Mode -eq 'Conflict'){
            [IO.File]::WriteAllText($seed,'current')
            $null=Invoke-GroupReplayGit @('commit','-qam','local conflict')
        }
        $old=Invoke-GroupReplayGit @('rev-parse','HEAD')
        $tip=if ($Mode -eq 'Revert') {$baseId} else {$second}
        $expectedTree=Invoke-GroupReplayGit @('rev-parse',"$tip^{tree}")
        $ids=(Invoke-GroupReplayGit @('rev-list','--date-order','--branches','--remotes','--tags','HEAD')) -split '\r?\n'
        $a=[array]::IndexOf($ids,$first)
        $b=[array]::IndexOf($ids,$second)
        if ($a -lt 0 -or $b -lt 0){throw 'Source commits missing from local fixture.'}
        $before=Get-GroupReplaySnapshot
        $info=New-GroupReplayProcess $exe
        $info.Environment['TMP']=$tempDir
        $info.Environment['TEMP']=$tempDir
        $info.Environment['REVGROVE_DATA_DIR']=$data
        $info.Environment['REVGROVE_TIMINGS']=$timing
        $info.Environment['REVGROVE_REPLAY_TRACE']=$state
        $info.Environment['REVGROVE_UI_LAYOUT']=$layout
        $probe.Start($info,$repo,($Mode -eq 'ReadOnly'))
        Wait-GroupReplayEvent 'history-complete'
        Invoke-GroupReplayButton "commit-$a"
        Invoke-GroupReplayButton 'history-select'
        Invoke-GroupReplayButton "commit-$b"
        if ($Mode -eq 'ReadOnly') {
            $ui=Read-GroupReplayLayout
            if (!$ui.Contains('history-mark-compare') -or $ui.Contains('history-mark-replay')) {throw 'Read-only mode exposed a write.'}
            if ((Get-GroupReplaySnapshot) -cne $before){throw 'Read-only UI changed the fixture.'}
        } else {
            Invoke-GroupReplayButton 'history-mark-replay'
            $selection=Wait-GroupReplayState 'opened'
            if ($selection.count -ne 2){throw 'Wrong selection count.'}
            if ($Mode -eq 'Revert'){Invoke-GroupReplayButton 'group-revert'}
            Invoke-GroupReplayButton 'group-preview'
            if ($Mode -eq 'Conflict'){
                $null=Wait-GroupReplayState 'stopped'
                if ((Get-GroupReplaySnapshot) -cne $before -or (Read-GroupReplayLayout).Contains('group-apply') -or
                    [IO.File]::ReadAllText($seed) -cne 'current' -or (Test-Path -LiteralPath $added)){
                    throw 'A second-step conflict changed the source or enabled publication.'
                }
                Invoke-GroupReplayButton 'group-close'
            } else {
                $plan=Wait-GroupReplayState 'ready'
                $ordered=if($Mode -eq 'Revert'){@($second,$first)}else{@($first,$second)}
                if (($plan.sources -join ',') -cne ($ordered -join ',') -or $plan.results.Count -ne 2 -or
                    $plan.results[1] -ne $plan.tip -or $plan.files -ne 2 -or $plan.picking -ne ($Mode -ne 'Revert')){
                    throw 'The rehearsal did not use dependency order or the expected tree.'
                }
                if ((Get-GroupReplaySnapshot) -cne $before){throw 'The private rehearsal wrote to the source.'}
                Invoke-GroupReplayButton 'group-paths'
                Invoke-GroupReplayButton 'group-paths'
                Invoke-GroupReplayButton 'group-approval'
                $verb=if ($Mode -eq 'Revert'){'REVERT'}else{'PICK'}
                $probe.Text("$verb 2 ")
                [Threading.Thread]::Sleep(160)
                if ((Read-GroupReplayLayout).Contains('group-apply')){throw 'Partial confirmation enabled publication.'}
                $probe.Text($plan.tip.Substring(0,10))
                [Threading.Thread]::Sleep(180)
                $probe.Key(0x0D)
                if ((Get-GroupReplaySnapshot) -cne $before){throw 'Enter published a group.'}
                if ($Mode -eq 'Stale'){[IO.File]::WriteAllText($seed,'external change')}
                Invoke-GroupReplayButton 'group-apply'
                if ($Mode -eq 'Stale'){
                    $null=Wait-GroupReplayState 'rejected'
                    if ((Get-GroupReplaySnapshot) -cne $before -or [IO.File]::ReadAllText($seed) -cne 'external change'){
                        throw 'Stale approval changed the source.'
                    }
                    Invoke-GroupReplayButton 'group-close'
                }else{
                    $null=Wait-GroupReplayState 'published'
                    Wait-GroupReplayEvent 'history-complete' 2
                    if ((Invoke-GroupReplayGit @('rev-parse','HEAD')) -ne $plan.tip -or
                        (Invoke-GroupReplayGit @('rev-parse','HEAD~1')) -ne $plan.results[0] -or
                        (Invoke-GroupReplayGit @('rev-parse','HEAD~2')) -ne $old -or
                        (Invoke-GroupReplayGit @('rev-parse','HEAD^{tree}')) -ne $expectedTree -or
                        (Invoke-GroupReplayGit @('rev-parse',"refs/heads/$($plan.recovery)")) -ne $old -or
                        (Invoke-GroupReplayGit @('status','--porcelain'))){throw 'Published chain, recovery branch or final checkout mismatch.'}
                    if ($Mode -eq 'Pick' -and (Invoke-GroupReplayGit @('log','-1','--format=%ae','HEAD~1')) -ne 'first@example.invalid'){
                        throw 'Cherry-pick author changed.'
                    }
                }
            }
        }
        if ((Invoke-GroupReplayGit @('rev-parse','refs/tags/source-unchanged')) -ne $second){throw 'Original tag changed.'}
        foreach ($marker in 'REVERT_HEAD','CHERRY_PICK_HEAD','sequencer','MERGE_HEAD','index.lock','HEAD.lock'){
            if(Test-Path -LiteralPath (Join-Path $repo ".git/$marker")){throw "Unexpected state $marker"}
        }
        if(Get-ChildItem -LiteralPath $tempDir -Filter 'sg-rewrite-*'){throw 'Leaked private replay directory.'}
        $report.Passed=$true
    } catch {
        $report.Failure=$_.Exception.Message
        throw
    } finally {
        try {
            if ($null -ne $probe.Child -and $probe.RequestClose()) {
                $null=$probe.Child.WaitForExit(30000)
                if ($probe.Child.HasExited) {$report.ExitCode=$probe.Child.ExitCode}
            }
        } finally {$probe.Dispose()}
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report['ExitCode'] -ne 0) {$report.Passed=$false}
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
    }
    if (!$report.Passed){throw "$Mode did not exit normally."}
    Write-Host "PASS $Mode"
}

foreach ($mode in 'Pick','Revert','Conflict','Stale','ReadOnly'){
    if ($Case -eq 'All' -or $Case -eq $mode) {Test-LocalGroupReplay $mode}
}
