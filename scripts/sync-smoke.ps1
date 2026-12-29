#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $ProbeFile = (Join-Path $PSScriptRoot 'WindowProbe.cs'),
    [ValidateRange(15, 180)] [int] $TimeoutSeconds = 55
)

# Every Git command is confined to a new fixture. The UI runs from an EXE
# copy on a private Win32 desktop, with the file transport as its only option.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'The synchronization smoke suite requires Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path $ProbeFile }
$root = Split-Path $PSScriptRoot
$tools = if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $root '.toolchain' }
$git = Join-Path $tools 'git\cmd\git.exe'
if (!(Test-Path -LiteralPath $git -PathType Leaf)) { throw 'The project Git executable is missing.' }
$id = [guid]::NewGuid().ToString('N')
$run = Join-Path $root ".local\sync-smoke\$id"
$sample = Join-Path ([IO.Path]::GetTempPath()) "sg-sync-window-$id"
$repo = Join-Path $sample '工作区 main'
$peer = Join-Path $sample 'peer'
$origin = Join-Path $sample 'origin.git'
$publish = Join-Path $sample 'publish.git'
$unexpected = Join-Path $sample 'other.git'
$linked = Join-Path $sample 'linked'
$homeDir = Join-Path $run 'home'
$data = Join-Path $run 'data'
$template = Join-Path $run 'empty-template'
$null = New-Item -ItemType Directory -Path $sample, $run
$null = New-Item -ItemType Directory -Path $repo, $homeDir, $data, $template
$exe = Join-Path $run 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$config = Join-Path $run 'empty.gitconfig'
$null = New-Item -ItemType File -Path $config
$layout = Join-Path $run 'layout.json'
$events = Join-Path $run 'events.tsv'
$waiting = Join-Path $sample 'pre-push.waiting'
$probe = [RevGroveProbe]::new()
$report = [ordered]@{
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Fixture = $sample
    Checks = [Collections.Generic.List[string]]::new()
    Clicks = [Collections.Generic.List[string]]::new()
    Frames = [Collections.Generic.List[object]]::new()
    InitialRepositoryOpens = 0
    ExitCode = $null
    Passed = $false
}
Write-Host "Artifacts $run"

function New-SyncFixtureProcess([string] $Program, [string] $Directory) {
    $info = [Diagnostics.ProcessStartInfo]::new($Program)
    $info.WorkingDirectory = $Directory
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $variables = $info.Environment
    foreach ($key in @($variables.Keys)) {
        if ($key -match '^(GIT_|REVGROVE_|SG_|SOURCEGIT_|XDG_)') { $null = $variables.Remove($key) }
    }
    $variables['HOME'] = $homeDir
    $variables['GIT_CEILING_DIRECTORIES'] = $sample
    $variables['GIT_ALLOW_PROTOCOL'] = 'file'
    $variables['GIT_CONFIG_NOSYSTEM'] = '1'
    $variables['GIT_CONFIG_GLOBAL'] = $config
    $variables['GIT_ATTR_NOSYSTEM'] = '1'
    $variables['GIT_TEMPLATE_DIR'] = $template
    $variables['GIT_TERMINAL_PROMPT'] = '0'
    $variables['GIT_OPTIONAL_LOCKS'] = '0'
    $variables['PATH'] = (Split-Path $git) + ';' + $variables['PATH']
    return $info
}

function Invoke-SyncFixtureGit([string] $Directory, [string[]] $Arguments) {
    $physical = (Resolve-Path -LiteralPath $Directory).ProviderPath
    if ($physical -ne $sample -and !$physical.StartsWith("$sample\", [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Invalid Git fixture directory.'
    }
    $info = New-SyncFixtureProcess $git $physical
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    $info.RedirectStandardError = $true
    foreach ($arg in @('-c','user.name=Sync Test','-c','user.email=sync@example.invalid',
                       '-c','commit.gpgSign=false','-c','core.autocrlf=false','-c','core.hooksPath=.off') + $Arguments) {
        $info.ArgumentList.Add($arg)
    }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $out = $child.StandardOutput.ReadToEndAsync()
        $err = $child.StandardError.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Fixture Git failed ($($child.ExitCode)) $($err.GetAwaiter().GetResult())" }
        return $out.GetAwaiter().GetResult().TrimEnd()
    } finally { $child.Dispose() }
}

function Get-SyncEventCount([string] $Name) {
    if (!(Test-Path -LiteralPath $events)) { return 0 }
    $stream = [IO.File]::Open($events, 'Open', 'Read', [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
    try {
        $reader = [IO.StreamReader]::new($stream)
        try { return [regex]::Matches($reader.ReadToEnd(), "\t$Name(\r?\n|$)").Count }
        finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
}

function Read-SyncFrame {
    if (Test-Path -LiteralPath $layout) {
        try {
            $json=[RevGroveProbe]::ReadShared($layout)
            if ($json) {return ($json | ConvertFrom-Json -AsHashtable)}
        } catch [IO.IOException] {}
    }
    return @{}
}

function Get-SyncRegion([string] $Name) {
    return (Read-SyncFrame)[$Name]
}

function Wait-SyncCheck([string] $Label, [scriptblock] $Condition) {
    $end = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $end) {
        $probe.Observe()
        if ($probe.Child.HasExited) { throw "Test application exited while waiting for $Label" }
        if (& $Condition) { $report.Checks.Add($Label); return }
        [Threading.Thread]::Sleep(70)
    }
    throw "Missing $Label. Inspect $run."
}

function Wait-SyncFrame(
    [string]$Label, [string]$Name, [string[]]$With=@(), [string[]]$Without=@(),
    [switch]$Focused, [switch]$Menu
) {
    $required=@($Name)+$With
    if ($Name -in 'sync-source','sync-destination') {
        $required+='sync-check-target','sync-cancel','sync-ordinary'
        $Without+='sync-confirm','sync-back','sync-reload','sync-stop','sync-preview'
    }
    if ($Focused) {$required+='text-input-ready'}
    if ($Menu) {$required+='input-all','input-undo','input-paste'}
    $geometry=@{Signature='';Since=0}
    $record=[ordered]@{Step=$Label;Polls=0;Target=$null;Handler=$null;Menu=@();BlockedBy=@()}
    $report.Frames.Add($record)
    Wait-SyncCheck $Label {
        # The toolbar and target form stay painted underneath other panels.
        # Authorize an action from one complete layout, never a mix of reads.
        $frame=Read-SyncFrame
        $record.Polls++
        $record.Menu=@($frame.Keys -match '^input-')
        $record.Handler=$frame['text-input-ready']
        $record.BlockedBy=@($Without | Where-Object {$frame.Contains($_)})
        $previous=$geometry.Signature
        $geometry.Signature=''
        if ($record.BlockedBy.Count -or (!$Menu -and $record.Menu.Count)) {return $false}
        $client=$probe.ClientSizeDips()
        $signature=$client -join ','
        foreach ($id in $required) {
            $box=$frame[$id]
            if (!$box -or $box.Count -ne 4 -or $box[2] -le 4 -or $box[3] -le 4 -or
                $box[0] -lt 0 -or $box[0] -ge $client[0] -or $box[1] -lt 0 -or $box[1] -ge $client[1]) {return $false}
            $signature+='/'+($box -join ',')
        }
        $field=$frame[$Name]
        if ($Focused) {
            $handler=$record.Handler
            if ([Math]::Abs($field[0]-$handler[0])+2 -gt $field[2]/2 -or
                [Math]::Abs($field[1]-$handler[1])+2 -gt $field[3]/2) {return $false}
        }
        $geometry.Signature=$signature
        if ($signature -cne $previous) {
            $geometry.Since=$probe.Clock.Elapsed.TotalMilliseconds
            return $false
        }
        if ($probe.Clock.Elapsed.TotalMilliseconds - $geometry.Since -lt 90) {return $false}
        $record.Target=$field
        return $true
    }
    return $record.Target
}

function Wait-SyncDismissed {
    $null=Wait-SyncFrame 'sync dialog closed' 'sync-fetch' -With 'sync-push' -Without @(
        'sync-cancel','sync-confirm','sync-back','sync-check-target','sync-preview',
        'sync-source','sync-destination','sync-stop','sync-reload','graph-close'
    )
}

function Invoke-SyncClick([string] $Name) {
    $with=@()
    $without=@()
    if ($Name -eq 'sync-confirm') {
        $with+='sync-back'
        $without+='sync-preview','sync-cancel','sync-check-target','sync-stop'
    } elseif ($Name -eq 'graph-publish') {
        $with+='graph-close'
    } elseif ($Name -in 'sync-preview','sync-check-target','sync-reload') {
        $with+='sync-cancel'
        $without+='sync-confirm','sync-back'
    }
    $current=Wait-SyncFrame "visible $Name" $Name -With $with -Without $without
    $probe.Click($current[0],$current[1],$false)
    $report.Clicks.Add($Name)
    [Threading.Thread]::Sleep(125)
    if ($Name -eq 'sync-cancel') {Wait-SyncDismissed}
}

function Invoke-SyncStep([string] $Button, [string] $Event) {
    $prior = Get-SyncEventCount $Event
    Invoke-SyncClick $Button
    Wait-SyncCheck "$Button -> $Event" { (Get-SyncEventCount $Event) -gt $prior }
    [Threading.Thread]::Sleep(135)
    # Wait for the review to be painted before testing Enter. A rejection
    # must restore the form without approval.
    if ($Event -in 'sync-preview-ready','sync-target-ready') {
        $null=Wait-SyncFrame "painted review after $Button" 'sync-confirm' -With 'sync-back' -Without 'sync-cancel','sync-stop'
    } elseif ($Event -eq 'sync-rejected') {
        $null=Wait-SyncFrame 'rejected target returned to form' 'sync-refresh-options' -With 'sync-cancel','sync-check-target' -Without 'sync-confirm','sync-back'
    }
}

function Complete-SyncAction {
    $history = Get-SyncEventCount 'history-complete'
    Invoke-SyncStep 'sync-confirm' 'sync-complete'
    Wait-SyncCheck 'updated checkout' { (Get-SyncEventCount 'history-complete') -gt $history }
    Wait-SyncDismissed
}

function Test-SyncEqual([string] $Actual, [string] $Expected, [string] $Label) {
    if ($Actual -cne $Expected) { throw "Failed $Label (expected $Expected, got $Actual)" }
    $report.Checks.Add($Label)
}

function Add-RemoteRevision([string] $Text) {
    [IO.File]::WriteAllText((Join-Path $peer 'remote.txt'),$Text)
    $null = Invoke-SyncFixtureGit $peer @('add','--','remote.txt')
    $null = Invoke-SyncFixtureGit $peer @('commit','-qm',$Text)
    $null = Invoke-SyncFixtureGit $peer @('push','--quiet','origin','HEAD:refs/heads/main')
    return Invoke-SyncFixtureGit $origin @('rev-parse','HEAD')
}

function Set-SyncTargetText([string]$Name,[string]$Value) {
    Invoke-SyncClick $Name
    $null=Wait-SyncFrame "focused target $Name" $Name -Focused
    # WM_CHAR is synchronous. Neither text nor clicks belong in a poll.
    $probe.Text($Value)
    # Only nonempty, edited fields expose both menu actions. This confirms
    # delivery without reading or changing the system clipboard. Final Git
    # references still have to match the exact source and destination.
    $where=Wait-SyncFrame "target ready for context menu $Name" $Name -Focused
    if (!$where){throw "Target field disappeared after entering text in $Name"}
    $probe.Click($where[0],$where[1],$true)
    $report.Clicks.Add("context-$Name")
    # The menu takes focus from the field. Escape restores its handler.
    $null=Wait-SyncFrame "edited target in $Name" $Name -Menu
    $probe.Key(27)
    $null=Wait-SyncFrame "target form active after editing $Name" $Name -Focused
}

function Test-DirectedTransfers {
    $third=Add-RemoteRevision 'single target'
    $null=Invoke-SyncFixtureGit $origin @('branch','unrelated',$third)
    $null=Invoke-SyncFixtureGit $origin @('tag','not-requested',$third)
    Invoke-SyncStep 'sync-fetch' 'sync-loaded'
    Invoke-SyncClick 'sync-remote-0'
    Invoke-SyncClick 'sync-into'
    Set-SyncTargetText 'sync-source' 'main'
    Set-SyncTargetText 'sync-destination' 'idle'
    $prior=Get-SyncEventCount 'sync-target-ready'
    $probe.Key(0x0D)
    [Threading.Thread]::Sleep(250)
    Test-SyncEqual (Get-SyncEventCount 'sync-target-ready') $prior 'Enter does not inspect remote'
    Invoke-SyncStep 'sync-check-target' 'sync-target-ready'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','refs/heads/idle')) $base 'checking peer leaves local target alone'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','refs/heads/idle')) $third 'fast-forward inactive branch'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','origin/main')) $second 'inactive fetch does not update tracking refs'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('for-each-ref','--format=%(objectname)','refs/revgrove/recovery/branches/')) $base 'inactive branch recovery'

    Invoke-SyncStep 'sync-fetch' 'sync-loaded'
    Invoke-SyncClick 'sync-remote-0'
    Invoke-SyncClick 'sync-one'
    Set-SyncTargetText 'sync-source' 'main'
    Invoke-SyncStep 'sync-check-target' 'sync-target-ready'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','origin/main')) $third 'single remote tracking target'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('for-each-ref','refs/remotes/origin/unrelated','refs/tags/not-requested')) '' 'no unrelated tracking refs or tags'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','HEAD')) $second 'selected fetch never switches HEAD'

    Invoke-SyncStep 'sync-push' 'sync-loaded'
    Invoke-SyncClick 'sync-remote-1'
    Invoke-SyncClick 'sync-publish-branch'
    Set-SyncTargetText 'sync-source' 'publish-me'
    Set-SyncTargetText 'sync-destination' 'publish-me'
    Invoke-SyncStep 'sync-check-target' 'sync-target-ready'
    $probe.Key(0x0D)
    [Threading.Thread]::Sleep(250)
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('for-each-ref','refs/heads/publish-me')) '' 'Enter cannot publish checked branch'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('rev-parse','refs/heads/publish-me')) $base 'publish an inactive local branch'
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('for-each-ref','refs/tags')) '' 'no implicit tag publication'

    Invoke-SyncClick 'commit-2'
    Invoke-SyncClick 'graph-relations'
    Invoke-SyncStep 'graph-publish' 'sync-loaded'
    Invoke-SyncClick 'sync-remote-1'
    Set-SyncTargetText 'sync-destination' '历史/指定'
    Invoke-SyncStep 'sync-check-target' 'sync-target-ready'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('rev-parse','refs/heads/历史/指定')) $first 'publish selected historical commit'

    foreach ($case in 'publish','duplicate') {
        Invoke-SyncStep 'sync-push' 'sync-loaded'
        Invoke-SyncClick 'sync-remote-1'
        Invoke-SyncClick 'sync-publish-tag'
        Set-SyncTargetText 'sync-source' 'publish-me'
        if($case -eq 'publish'){
            Invoke-SyncStep 'sync-check-target' 'sync-target-ready'
            Complete-SyncAction
        }else{
            Invoke-SyncStep 'sync-check-target' 'sync-rejected'
            Test-SyncEqual ([string]($null -eq (Get-SyncRegion 'sync-confirm'))) 'True' 'duplicate tag has no confirmation action'
            Invoke-SyncClick 'sync-cancel'
        }
    }
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('rev-parse','refs/tags/publish-me')) $tagObject 'preserve annotated tag object'
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('rev-parse','refs/heads/publish-me')) $base 'same-named branch unchanged'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','--abbrev-ref','@{upstream}')) 'publish/main' 'targeted operations preserve upstream'

    # Explicitly use origin even though the current upstream is publish.
    Invoke-SyncStep 'sync-push' 'sync-loaded'
    Invoke-SyncClick 'sync-remote-0'
    Invoke-SyncClick 'sync-publish-branch'
    Set-SyncTargetText 'sync-source' 'main'
    Set-SyncTargetText 'sync-destination' 'race'
    Invoke-SyncStep 'sync-check-target' 'sync-target-ready'
    $null=Invoke-SyncFixtureGit $origin @('update-ref','refs/heads/race',$base)
    Invoke-SyncStep 'sync-confirm' 'sync-failed'
    Test-SyncEqual (Invoke-SyncFixtureGit $origin @('rev-parse','refs/heads/race')) $base 'competing creation is never fast-forwarded'
    Wait-SyncCheck 'retry requires refreshing' { $null -ne (Get-SyncRegion 'sync-reload') }
    Invoke-SyncStep 'sync-reload' 'sync-loaded'
    $previousRejection=Get-SyncEventCount 'sync-rejected'
    $previousReady=Get-SyncEventCount 'sync-target-ready'
    Invoke-SyncClick 'sync-check-target'
    Wait-SyncCheck 'checked destination after reload' {
        (Get-SyncEventCount 'sync-rejected') -gt $previousRejection -or (Get-SyncEventCount 'sync-target-ready') -gt $previousReady
    }
    Test-SyncEqual (Get-SyncEventCount 'sync-target-ready') $previousReady 'reload preserves manually selected remote'
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('for-each-ref','refs/heads/race')) '' 'no fallback publication to upstream'
    Invoke-SyncClick 'sync-cancel'
}

try {
    $null = Invoke-SyncFixtureGit $repo @('init','-q','-b','main')
    [IO.File]::WriteAllText((Join-Path $repo 'local.txt'),'initial')
    $null = Invoke-SyncFixtureGit $repo @('add','--','local.txt')
    $null = Invoke-SyncFixtureGit $repo @('commit','-qm','base')
    $base = Invoke-SyncFixtureGit $repo @('rev-parse','HEAD')
    $null = Invoke-SyncFixtureGit $sample @('clone','-q','--bare','--no-local',$repo,$origin)
    $null = Invoke-SyncFixtureGit $sample @('clone','-q','--no-local',$origin,$peer)
    $null=Invoke-SyncFixtureGit $repo @('branch','idle')
    $null=Invoke-SyncFixtureGit $repo @('branch','publish-me')
    $null=Invoke-SyncFixtureGit $repo @('tag','-a','publish-me','-m','retain this annotation')
    $tagObject=Invoke-SyncFixtureGit $repo @('rev-parse','refs/tags/publish-me')
    foreach ($server in $publish,$unexpected) {
        $null = Invoke-SyncFixtureGit $sample @('init','-q','--bare','-b','main',$server)
    }
    $null = Invoke-SyncFixtureGit $repo @('remote','add','origin',$origin)
    $null = Invoke-SyncFixtureGit $repo @('remote','add','publish',$publish)
    $null = Invoke-SyncFixtureGit $repo @('config','remote.publish.push','+refs/heads/*:refs/heads/*')
    $null = Invoke-SyncFixtureGit $repo @('config','push.followTags','true')
    $null = Invoke-SyncFixtureGit $repo @('worktree','add','--quiet','--detach','--',$linked,'HEAD')
    $first = Add-RemoteRevision 'advance one'

    $start = New-SyncFixtureProcess $exe $repo
    $start.Environment['REVGROVE_DATA_DIR'] = $data
    $start.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $start.Environment['REVGROVE_TIMINGS'] = $events
    $start.Environment['REVGROVE_FIXTURE_WAITING'] = $waiting.Replace('\','/')
    $start.Environment['REVGROVE_FIXTURE_PWSH'] = (Join-Path $PSHOME 'pwsh.exe').Replace('\','/')
    $probe.Start($start, $repo)
    $null = $probe.Child.Handle
    Wait-SyncCheck 'first diff loaded' { (Get-SyncEventCount 'diff-ready') -ge 1 }
    [Threading.Thread]::Sleep(1400)
    $report.InitialRepositoryOpens = Get-SyncEventCount 'repository-open'
    Test-SyncEqual $report.InitialRepositoryOpens '1' 'initial linked checkout produced no redundant open'

    Invoke-SyncStep 'sync-fetch' 'sync-loaded'
    Invoke-SyncClick 'sync-remote-0'
    Invoke-SyncStep 'sync-preview' 'sync-preview-ready'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('for-each-ref','refs/remotes')) '' 'fetch preview has no side effects'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','origin/main')) $first 'selected fetch'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','HEAD')) $base 'fetch preserves local HEAD'

    Invoke-SyncStep 'sync-upstream' 'sync-loaded'
    Invoke-SyncClick 'sync-choice-0'
    Invoke-SyncStep 'sync-preview' 'sync-preview-ready'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','--abbrev-ref','@{upstream}')) 'origin/main' 'associate upstream'

    $second = Add-RemoteRevision 'advance two'
    Invoke-SyncStep 'sync-pull' 'sync-loaded'
    Invoke-SyncClick 'sync-fetch-only'
    Invoke-SyncStep 'sync-preview' 'sync-preview-ready'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','origin/main')) $second 'pull fetch-only updates tracking'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','HEAD')) $base 'pull fetch-only preserves local HEAD'
    Invoke-SyncStep 'sync-pull' 'sync-loaded'
    Invoke-SyncStep 'sync-preview' 'sync-preview-ready'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','HEAD')) $second 'default pull is a fast-forward'
    Test-SyncEqual ([IO.File]::ReadAllText((Join-Path $repo 'remote.txt'))) 'advance two' 'checkout was updated'

    Invoke-SyncStep 'sync-upstream' 'sync-loaded'
    Invoke-SyncClick 'sync-untrack'
    Invoke-SyncStep 'sync-preview' 'sync-preview-ready'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('for-each-ref','--format=%(upstream)','refs/heads/main')) '' 'remove upstream'

    Invoke-SyncStep 'sync-push' 'sync-loaded'
    Invoke-SyncClick 'sync-remote-1'
    Invoke-SyncClick 'sync-set-upstream'
    Invoke-SyncStep 'sync-preview' 'sync-preview-ready'
    $probe.Key(0x0D)
    [Threading.Thread]::Sleep(300)
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('for-each-ref')) '' 'Enter does not confirm publication'
    Complete-SyncAction
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('rev-parse','HEAD')) $second 'first publication destination'
    Test-SyncEqual (Invoke-SyncFixtureGit $repo @('rev-parse','--abbrev-ref','@{upstream}')) 'publish/main' 'set upstream after publication'

    Invoke-SyncStep 'sync-push' 'sync-loaded'
    Invoke-SyncStep 'sync-preview' 'sync-preview-ready'
    $null = Invoke-SyncFixtureGit $repo @('config','remote.publish.pushurl',$unexpected)
    Invoke-SyncStep 'sync-confirm' 'sync-failed'
    Test-SyncEqual (Invoke-SyncFixtureGit $unexpected @('for-each-ref')) '' 'changed push target rejected'
    Invoke-SyncClick 'sync-cancel'
    $null = Invoke-SyncFixtureGit $repo @('config','--unset','remote.publish.pushurl')
    Test-DirectedTransfers

    # Hold a local push in a private pre-push hook, then cancel from the UI.
    # The hook can never publish, even if cancellation itself regresses.
    $hooks = Join-Path $repo '.git\hooks'
    $null = New-Item -ItemType Directory -Path $hooks -Force
    $hook = @'
#!/bin/sh
: > "$REVGROVE_FIXTURE_WAITING"
"$REVGROVE_FIXTURE_PWSH" -NoProfile -NonInteractive -WindowStyle Hidden -Command "Start-Sleep -Seconds 15"
exit 1
'@
    [IO.File]::WriteAllText((Join-Path $hooks 'pre-push'), $hook.Replace([string][char]13,'') + [char]10)
    $previous = Get-SyncEventCount 'history-complete'
    $null = Invoke-SyncFixtureGit $repo @('commit','--allow-empty','-qm','only local')
    Wait-SyncCheck 'external commit reload' { (Get-SyncEventCount 'history-complete') -gt $previous }
    [Threading.Thread]::Sleep(900)
    Invoke-SyncStep 'sync-push' 'sync-loaded'
    Invoke-SyncStep 'sync-preview' 'sync-preview-ready'
    Invoke-SyncClick 'sync-confirm'
    Wait-SyncCheck 'local pre-push hook running' { Test-Path -LiteralPath $waiting }
    $stop = [Diagnostics.Stopwatch]::StartNew()
    Invoke-SyncStep 'sync-stop' 'sync-failed'
    $report.CancelMs = [math]::Round($stop.Elapsed.TotalMilliseconds,2)
    if ($report.CancelMs -gt 10000) { throw 'Cancellation waited for the full hook delay.' }
    Test-SyncEqual (Invoke-SyncFixtureGit $publish @('rev-parse','HEAD')) $second 'cancelled push left server unchanged'
    Invoke-SyncClick 'sync-cancel'
    Test-SyncEqual (Invoke-SyncFixtureGit $linked @('rev-parse','HEAD')) $base 'linked checkout unchanged'
    $report.Passed = $true
} catch {
    $report.Failure = $_.Exception.Message
    throw
} finally {
    try {
        if ($null -ne $probe.Child -and $probe.RequestClose()) {
            $null = $probe.Child.WaitForExit(30000)
            if ($probe.Child.HasExited) { $report.ExitCode = $probe.Child.ExitCode }
        }
    } finally {
        $probe.Dispose()
        $report.Forced = $probe.Forced
        if ($report.Forced -or $report.ExitCode -ne 0) { $report.Passed = $false }
        $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8NoBOM
    }
}
if (!$report.Passed) { throw 'Synchronization smoke application did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks, cancellation $($report.CancelMs) ms."
