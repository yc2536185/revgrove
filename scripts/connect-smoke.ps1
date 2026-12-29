#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $ProbeFile = (Join-Path $PSScriptRoot 'WindowProbe.cs'),
    [ValidateRange(10,300)][int] $TimeoutSeconds = 45
)
# Explicit local fixtures only. Creation tests must run OUTSIDE a repository
# because repository nesting is rejected by the application.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Use PowerShell 7.2 on Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path $ProbeFile }
if (![RevGroveProbe].GetMethod('Click')) { throw 'The live-layout WindowProbe is required.' }
$root = Split-Path $PSScriptRoot
$tools = if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $root '.toolchain' }
$git = Join-Path $tools 'git\cmd\git.exe'
if (!(Test-Path -LiteralPath $git)) { throw 'Install the private Git toolchain first.' }
$id = [guid]::NewGuid().ToString('N')
$run = Join-Path $root ".local\connect-smoke\$id"
$sample = Join-Path ([IO.Path]::GetTempPath()) "sg-connect-window-$id"
$seed = Join-Path $sample 'seed'
$source = Join-Path $sample 'source.git'
$blocked = Join-Path $sample 'non-empty'
$created = Join-Path $sample '新建仓库'
$cloned = Join-Path $sample '本地克隆'
$data = Join-Path $run 'data'
$homeDir = Join-Path $run 'home'
$template = Join-Path $run 'template'
$null = New-Item -ItemType Directory -Path $sample,$run
$null = New-Item -ItemType Directory -Path $seed,$blocked,$data,$homeDir,$template
$sentinel = Join-Path $blocked 'preserve.txt'
[IO.File]::WriteAllText($sentinel,'unchanged')
$config = Join-Path $run 'empty.gitconfig'
$null = New-Item -ItemType File -Path $config
$exe = Join-Path $run 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$layout = Join-Path $run 'layout.json'
$timing = Join-Path $run 'timings.tsv'
$probe = [RevGroveProbe]::new()
$report = [ordered]@{
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    LocalFixture = $sample
    Checks = [Collections.Generic.List[string]]::new()
    Clicks = [Collections.Generic.List[string]]::new()
    Frames = [Collections.Generic.List[object]]::new()
    ExitCode = $null
    Passed = $false
}
Write-Host "Artifacts $run"
Write-Host "Local fixture $sample"

function New-ConnectProcess([string] $Program,[string] $Directory) {
    $info = [Diagnostics.ProcessStartInfo]::new($Program)
    $info.WorkingDirectory = $Directory
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['GIT_CONFIG_GLOBAL'] = $config
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_CEILING_DIRECTORIES'] = $sample
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    $vars['PATH'] = (Split-Path $git) + ';' + $vars['PATH']
    return $info
}

function Invoke-ConnectGit([string] $Directory,[string[]] $Arguments) {
    $cmd = New-ConnectProcess $git $Directory
    $cmd.RedirectStandardOutput = $true
    $cmd.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    foreach ($arg in @('-c','user.name=Connect test','-c','user.email=connect@example.invalid','-c','core.autocrlf=false') + $Arguments) {
        $cmd.ArgumentList.Add($arg)
    }
    $child = [Diagnostics.Process]::Start($cmd)
    try {
        $response = $child.StandardOutput.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Fixture Git failed ($($child.ExitCode))." }
        return $response.GetAwaiter().GetResult().TrimEnd()
    } finally { $child.Dispose() }
}

function Wait-Connection([string] $Label,[scriptblock] $Check) {
    $end = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $end) {
        $probe.Observe()
        if (& $Check) { $report.Checks.Add($Label); return }
        [Threading.Thread]::Sleep(70)
    }
    throw "Missing $Label. Inspect $run."
}

function Get-ConnectEvents {
    if (Test-Path -LiteralPath $timing) {
        # ReadRecords discards the unterminated final line of an append.
        foreach ($record in [RevGroveProbe]::ReadRecords($timing)) {
            $record -replace '^[^\t]*\t',''
        }
    }
}

function Wait-ConnectEvents([int]$After,[string[]]$Expected) {
    Wait-Connection "new $($Expected -join ' + ') after record $After" {
        $fresh=@(Get-ConnectEvents | Select-Object -Skip $After)
        foreach ($outcome in 'connect-failed','connect-invalid','remote-applied','init-complete','clone-complete') {
            if ($fresh -ccontains $outcome -and $Expected -cnotcontains $outcome) {
                throw "Unexpected $outcome while waiting for $($Expected -join ', '). Inspect $run."
            }
        }
        foreach ($name in $Expected) {
            if ($fresh -cnotcontains $name) {return $false}
        }
        return $true
    }
}

function Read-ConnectLayout {
    if (Test-Path -LiteralPath $layout) {
        try {return [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable}
        catch [IO.IOException] {}
    }
    return @{}
}

function Get-ConnectFrameKey($Frame,$Client,[string[]]$Present,[string[]]$Absent,[string]$Focused) {
    # GPUI also reports the toolbar underneath a modal. All assertions and
    # the coordinates of the next action must come from this same snapshot.
    foreach ($key in $Absent) {
        if ($Frame.Contains($key)) {return}
    }
    $signature=$Client -join ','
    foreach ($key in $Present) {
        $box=$Frame[$key]
        if (!$box -or $box.Count -ne 4 -or $box[2] -le 4 -or $box[3] -le 4 -or
            $box[0] -lt 0 -or $box[0] -ge $Client[0] -or
            $box[1] -lt 0 -or $box[1] -ge $Client[1]) {return}
        $signature+='/'+($box -join ',')
    }
    if ($Focused) {
        $field=$Frame[$Focused]
        $handler=$Frame['text-input-ready']
        if (!$field -or $field.Count -ne 4 -or !$handler -or $handler.Count -ne 4 -or
            $handler[2] -le 0 -or $handler[3] -le 0 -or
            [math]::Abs($handler[0]-$field[0])+2 -ge $field[2]/2 -or
            [math]::Abs($handler[1]-$field[1])+2 -ge $field[3]/2) {return}
        $signature+='/'+($handler -join ',')
    }
    return $signature
}

function Wait-ConnectFrame([string[]]$Present,[string[]]$Absent=@(),[string]$Focused='') {
    $state=@{Previous='';Frame=$null}
    $diagnostic=[ordered]@{Present=$Present;Absent=$Absent;Focused=$Focused;Client=$null;Bounds=$null;Blocked=@()}
    $report.Frames.Add($diagnostic)
    Wait-Connection "stable $($Present -join ',') without [$($Absent -join ',')] focus [$Focused]" {
        $frame=Read-ConnectLayout
        if (!$frame.Count -or $null -eq $probe.WindowMs) {
            $state.Previous=''
            return $false
        }
        $client=$probe.ClientSizeDips()
        $key=Get-ConnectFrameKey $frame $client $Present $Absent $Focused
        $diagnostic.Client=$client
        $diagnostic.Bounds=$frame[$Present[0]]
        $diagnostic.Blocked=@($Absent | Where-Object { $frame.Contains($_) })
        $stable=$key -and $state.Previous -ceq $key
        $state.Previous=$key
        if (!$stable) {return $false}
        $state.Frame=$frame
        return $true
    }
    return $state.Frame
}

function Invoke-ConnectButton(
    [string]$Name,[string[]]$With=@(),[string[]]$Without=@(),
    [string]$Focused='',[string[]]$Expected=@()
) {
    $frame=Wait-ConnectFrame (@($Name)+$With) $Without $Focused
    $bounds=$frame[$Name]
    $mark=@(Get-ConnectEvents).Count
    # Never retransmit a gesture because its result has not painted yet.
    $probe.Click($bounds[0],$bounds[1],$false)
    $report.Clicks.Add($Name)
    if ($Expected.Count) {Wait-ConnectEvents $mark $Expected}
}

function Set-ConnectInput([string]$Field,[string]$Text,[string[]]$Form) {
    Invoke-ConnectButton $Field -With $Form -Without 'remote-add'
    $null=Wait-ConnectFrame $Form -Absent 'remote-add' -Focused $Field
    $probe.Text($Text)
}

$closed=@('connect-cancel','connect-submit','connect-destination','connect-name','connect-url','remote-add','text-input-ready')
$initForm=@('connect-destination','connect-name','connect-submit','connect-cancel')
$cloneForm=@('connect-url','connect-destination','clone-branch','clone-depth','connect-submit','connect-cancel')
$reviewForm=@('connect-submit','connect-cancel')
$reviewAbsent=@('connect-name','connect-url','connect-destination','remote-add','text-input-ready')

try {
    $null = Invoke-ConnectGit $seed @('init','-q','-b','main','.')
    [IO.File]::WriteAllText((Join-Path $seed '内容.txt'),'sample')
    $null = Invoke-ConnectGit $seed @('add','--','内容.txt')
    $null = Invoke-ConnectGit $seed @('commit','-q','-m','seed')
    $head = Invoke-ConnectGit $seed @('rev-parse','HEAD')
    $null = Invoke-ConnectGit $sample @('clone','-q','--bare','--no-local','seed','source.git')
    if ((Invoke-ConnectGit $source @('rev-parse','HEAD')) -ne $head) { throw 'Invalid local bare fixture.' }

    $start = New-ConnectProcess $exe $seed
    $start.Environment['REVGROVE_DATA_DIR'] = $data
    $start.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $start.Environment['REVGROVE_TIMINGS'] = $timing
    $probe.Start($start,$seed)
    $null = $probe.Child.Handle
    Wait-ConnectEvents 0 @('repository-open','history-complete')
    Invoke-ConnectButton 'connect-init' -With 'tab-0','commit-0' -Without $closed -Expected 'connect-open'
    Set-ConnectInput 'connect-destination' $blocked $initForm
    Invoke-ConnectButton 'connect-submit' -With $initForm -Focused 'connect-destination' -Expected 'connect-failed'
    if ([IO.File]::ReadAllText($sentinel) -ne 'unchanged' -or (Test-Path (Join-Path $blocked '.git'))) {
        throw 'Nonempty directory protection failed.'
    }
    # The failed form has returned from its busy state and released the
    # destination field. The toolbar can be painted underneath it throughout.
    Invoke-ConnectButton 'connect-cancel' -With $initForm -Without 'text-input-ready'
    Invoke-ConnectButton 'connect-init' -With 'tab-0','commit-0' -Without $closed -Expected 'connect-open'
    Set-ConnectInput 'connect-destination' $created $initForm
    Invoke-ConnectButton 'connect-submit' -With $initForm -Focused 'connect-destination' -Expected 'init-complete','repository-open'
    if ((Invoke-ConnectGit $created @('branch','--show-current')) -ne 'main') { throw 'Wrong initial branch.' }

    Invoke-ConnectButton 'connect-clone' -With 'tab-1','connect-remotes' -Without $closed -Expected 'connect-open'
    Set-ConnectInput 'connect-url' $source $cloneForm
    Set-ConnectInput 'connect-destination' $cloned $cloneForm
    Invoke-ConnectButton 'connect-submit' -With $cloneForm -Focused 'connect-destination' -Expected 'clone-complete','repository-open','history-complete'
    if ((Invoke-ConnectGit $cloned @('rev-parse','HEAD')) -ne $head -or
        [IO.File]::ReadAllText((Join-Path $cloned '内容.txt')) -cne 'sample') { throw 'Clone content mismatch.' }

    foreach ($operation in 'rename','fetch-url','push-url','remove','add') {
        Invoke-ConnectButton 'connect-remotes' -With 'tab-2','commit-0' -Without $closed -Expected 'connect-open','remote-listed'
        $before = Invoke-ConnectGit $cloned @('remote','-v')
        $refs = Invoke-ConnectGit $cloned @('for-each-ref','refs/remotes')
        $list=@('connect-cancel','remote-add')
        if ($operation -ne 'add') {$list+='remote-row-0'}
        $preview=@()
        if ($operation -eq 'remove') {$preview+='remote-preview'}
        Invoke-ConnectButton "remote-$operation" -With $list -Without 'connect-submit','connect-destination','connect-name','connect-url' -Expected $preview
        $editForm=@('connect-submit','connect-cancel')
        if ($operation -in 'rename','add') {$editForm+='connect-name'}
        if ($operation -in 'fetch-url','push-url','add') {$editForm+='connect-url'}
        switch ($operation) {
            'rename' { Set-ConnectInput 'connect-name' 'upstream' $editForm }
            'fetch-url' { Set-ConnectInput 'connect-url' $seed $editForm }
            'push-url' { Set-ConnectInput 'connect-url' $source $editForm }
            'add' {
                Set-ConnectInput 'connect-name' 'backup' $editForm
                Set-ConnectInput 'connect-url' $source $editForm
            }
        }
        if ($operation -eq 'rename') {
            # Hold the preview button while Enter starts the read-only
            # check. Release over the new button without a second press.
            $form=(Wait-ConnectFrame $editForm -Absent 'remote-add' -Focused 'connect-name')['connect-submit']
            $mark=@(Get-ConnectEvents).Count
            $probe.Pointer(0x200,$form[0],$form[1],0)
            $probe.Pointer(0x201,$form[0],$form[1],1)
            $probe.Key(13)
            Wait-ConnectEvents $mark 'remote-preview'
        } elseif ($operation -ne 'remove') {
            Invoke-ConnectButton 'connect-submit' -With $editForm -Without 'remote-add' -Focused 'connect-url' -Expected 'remote-preview'
        }
        $review=Wait-ConnectFrame $reviewForm $reviewAbsent
        if ($operation -eq 'rename') {
            $confirm=$review['connect-submit']
            $probe.Pointer(0x200,$confirm[0],$confirm[1],1)
            $probe.Pointer(0x202,$confirm[0],$confirm[1],0)
            $probe.Key(13)
            # This quiet period is a negative assertion, never a readiness gate.
            [Threading.Thread]::Sleep(250)
            if (@(Get-ConnectEvents) -ccontains 'remote-applied') {
                throw 'The old gesture or repeated Enter confirmed a newly completed preview.'
            }
            $null=Wait-ConnectFrame $reviewForm $reviewAbsent
            $report.Checks.Add('held press and Enter left the reviewed remote unchanged')
        }
        if ((Invoke-ConnectGit $cloned @('remote','-v')) -cne $before -or
            (Invoke-ConnectGit $cloned @('for-each-ref','refs/remotes')) -cne $refs) {
            throw 'Remote changed before confirmation.'
        }
        Invoke-ConnectButton 'connect-submit' -With $reviewForm -Without $reviewAbsent -Expected 'remote-applied','repository-open','history-complete'
        switch ($operation) {
            'rename' {
                if ((Invoke-ConnectGit $cloned @('config','branch.main.remote')) -ne 'upstream') { throw 'Tracking rename failed.' }
            }
            'fetch-url' {
                if ([IO.Path]::GetFullPath((Invoke-ConnectGit $cloned @('remote','get-url','upstream'))) -ne $seed) { throw 'Fetch URL mismatch.' }
            }
            'push-url' {
                if ([IO.Path]::GetFullPath((Invoke-ConnectGit $cloned @('remote','get-url','--push','upstream'))) -ne $source) { throw 'Push URL mismatch.' }
            }
            'remove' {
                if ((Invoke-ConnectGit $cloned @('remote')) -or (Invoke-ConnectGit $cloned @('for-each-ref','refs/remotes'))) { throw 'Remote removal failed.' }
            }
            'add' {
                if ((Invoke-ConnectGit $cloned @('remote')) -ne 'backup') { throw 'Remote addition failed.' }
            }
        }
    }
    $null=Wait-ConnectFrame @('connect-remotes','tab-2','commit-0') $closed
    $events=@(Get-ConnectEvents)
    foreach ($pair in @{
        'connect-open'=8; 'connect-failed'=1; 'connect-invalid'=0; 'init-complete'=1; 'clone-complete'=1
        'remote-listed'=5; 'remote-preview'=5; 'remote-applied'=5
    }.GetEnumerator()) {
        if (@($events -ceq $pair.Key).Count -ne $pair.Value) {throw "Unexpected event count: $($pair.Key)"}
        $report.Checks.Add("$($pair.Key) exactly $($pair.Value)")
    }
    if ((Invoke-ConnectGit $source @('rev-parse','HEAD')) -ne $head -or
        (Invoke-ConnectGit $cloned @('rev-parse','HEAD')) -ne $head -or
        (Invoke-ConnectGit $cloned @('status','--porcelain'))) {
        throw 'A configuration operation changed repository content.'
    }
    $report.Passed = $true
} catch {
    $report.Error = $_.Exception.Message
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
        if ($probe.Forced -or $report.ExitCode -ne 0) { $report.Passed = $false }
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8NoBOM
    }
}
if (!$report.Passed) { throw 'Connection smoke window did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) private desktop clicks."
