#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $ProbeFile = (Join-Path $PSScriptRoot 'WindowProbe.cs'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

# A disposable, unborn checkout. No real Git identity, configuration,
# profile, working file or external server is used by this test.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Use PowerShell on Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path $ProbeFile }
if (![RevGroveProbe].GetMethod('ReadRecords')) { throw 'The shared-read WindowProbe is required.' }
$root = Split-Path $PSScriptRoot
$tools = if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $root '.toolchain' }
$git = Join-Path $tools 'git\cmd\git.exe'
$id = [guid]::NewGuid().ToString('N')
$run = Join-Path $root ".local\settings-smoke\$id"
$sample = Join-Path ([IO.Path]::GetTempPath()) "sg-identity-window-$id"
$repo = Join-Path $sample '仓库'
$linked = Join-Path $sample 'linked'
$data = Join-Path $run 'data'
$homeDir = Join-Path $run 'home'
$template = Join-Path $run 'no-template'
$null = New-Item -ItemType Directory -Path $run, $sample
$null = New-Item -ItemType Directory -Path $repo, $data, $homeDir, $template
$exe = Join-Path $run 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$layout = Join-Path $run 'layout.json'
$events = Join-Path $run 'events.tsv'
$config = Join-Path $run 'test.gitconfig'
@'
[user]
    useConfigOnly = true
[core]
    autocrlf = false
[pull]
    ff = true
[credential]
    helper = !echo NEVER_DISPLAY_THIS > unexpected-helper
'@ | Set-Content -LiteralPath $config -Encoding utf8NoBOM
$globalBefore = (Get-FileHash -LiteralPath $config).Hash
$probe = [RevGroveProbe]::new()
$report = [ordered]@{
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Fixture = $sample
    Checks = [Collections.Generic.List[string]]::new()
    Clicks = [Collections.Generic.List[string]]::new()
    Replies = [Collections.Generic.List[object]]::new()
    ExitCode = $null
    Passed = $false
}
Write-Host "Artifacts $run"

function New-SettingsProcess([string] $Program, [string] $Directory) {
    $info = [Diagnostics.ProcessStartInfo]::new($Program)
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $Directory
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|REVGROVE_|SG_|SOURCEGIT_|XDG_|EMAIL$)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['GIT_CONFIG_GLOBAL'] = $config
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_CEILING_DIRECTORIES'] = $sample
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    $vars['PATH'] = (Split-Path $git) + ';' + $vars['PATH']
    return $info
}

function Invoke-SettingsGit([string] $Directory, [string[]] $Arguments) {
    if ($Directory -notin @($repo,$linked)) { throw 'Not a settings fixture path.' }
    $info = New-SettingsProcess $git $Directory
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    $info.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
    foreach ($arg in @('--literal-pathspecs') + $Arguments) { $info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $output = $child.StandardOutput.ReadToEndAsync()
        $err = $child.StandardError.ReadToEndAsync()
        $child.WaitForExit()
        # Git diagnostics can include a configuration value.
        if ($child.ExitCode) { throw "Fixture Git failed ($($child.ExitCode))" }
        return $output.GetAwaiter().GetResult().TrimEnd()
    } finally { $child.Dispose() }
}

function Get-SettingsEventCount([string] $Name) {
    if (!(Test-Path -LiteralPath $events)) { return 0 }
    try {
        return @([RevGroveProbe]::ReadRecords($events) | Where-Object { $_.EndsWith(([string][char]9) + $Name) }).Count
    } catch [IO.IOException] { return 0 }
}

function Wait-SettingsCondition([string] $Label, [scriptblock] $Check) {
    $end = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $end) {
        $probe.Observe()
        if ($probe.Child.HasExited) { throw "Settings window closed while waiting for $Label" }
        try {
            if (& $Check) { $report.Checks.Add($Label); return }
        } catch [IO.IOException] {
            # A layout file can be replaced during observation.
        }
        [Threading.Thread]::Sleep(75)
    }
    throw "Missing $Label. Inspect $run."
}

# The toolbar remains in the layout behind dialogs. Reading settings can
# also show Close on its own, and all configuration pages share Preview.
$settingsViews=@{
    Main=@()
    Local=@()
    Menu=@('repo-settings','modules-open','cancel-action')
    Commit=@('commit-message','run-action','cancel-action')
    FileMenu=@('ignore-local')
    Identity=@('repo-settings-preview','repo-name','repo-email','repo-clear-name','repo-clear-email')
    Endings=@('repo-settings-preview','repo-value-22','repo-value-23','repo-value-32','repo-value-42')
    Branches=@('repo-settings-preview','repo-value-51','repo-value-93')
    Ignore=@('repo-ignore-add','repo-ignore-input')
    Rules=@('repo-ignore-add','repo-ignore-input','repo-ignore-remove-0')
    Review=@('repo-settings-confirm','repo-settings-back')
}
foreach ($page in 'Identity','Endings','Branches','Ignore','Rules') {
    $settingsViews[$page]+='repo-settings-close','repo-settings-refresh','repo-settings-identity','repo-settings-endings','repo-settings-branches','repo-settings-ignore'
}
$settingsMarkers=@('commit-frozen','palette-input','dismiss-palette')+@($settingsViews.Values | ForEach-Object {$_} | Sort-Object -Unique)

function Get-SettingsFrame([string]$View,[string]$Button='',[string]$Focus='',[int]$PreviousGap=0) {
    if (!$settingsViews.ContainsKey($View)) {throw "Unknown settings view $View"}
    $show=$settingsViews[$View]
    $hide=@($settingsMarkers | Where-Object {$_ -notin $show})
    if ($View -in 'Main','Local') {$show+='action-menu','local','refresh'}
    if ($View -eq 'Local') {$show+='toolbar-branch'; $hide+='history-search'}
    if ($Button) {$show+=$Button}
    if (!$Focus) {$hide+='text-input-ready'}
    $sampled=@{Last=''}
    Wait-SettingsCondition "painted $View [$Button] focus [$Focus] after $($report.Clicks.Count) actions" {
        $prior=$sampled.Last
        $sampled.Last=''
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if (!$frame.Count -or $null -eq $probe.WindowMs) {return $false}
        foreach ($key in $hide) {if ($frame.Contains($key)) {return $false}}
        $client=$probe.ClientSizeDips()
        $boxes=[ordered]@{}
        foreach ($key in $show) {
            $rect=$frame[$key]
            if (!$rect -or $rect.Count -ne 4 -or $rect[2] -lt 4 -or $rect[3] -lt 4 -or
                $rect[0] -lt 0 -or $rect[0] -ge $client[0] -or $rect[1] -lt 0 -or $rect[1] -ge $client[1]) {return $false}
            $boxes[$key]=$rect
        }
        if ($Focus) {
            $field=$boxes[$Focus]
            $handler=$frame['text-input-ready']
            if (!$field -or !$handler -or $handler.Count -ne 4 -or $handler[2] -le 0 -or $handler[3] -le 0 -or
                [math]::Abs($handler[0]-$field[0])+2 -ge $field[2]/2 -or
                [math]::Abs($handler[1]-$field[1])+2 -ge $field[3]/2) {return $false}
            $boxes['text-input-ready']=$handler
        }
        # A rejected removal and its subsequent reload have exactly the
        # same rule buttons. The error between the list and footer disappears.
        if ($PreviousGap -gt 0 -and ($boxes['repo-settings-close'][1] - $boxes['repo-ignore-remove-0'][1]) -ge $PreviousGap) {
            return $false
        }
        $sampled.Last=$boxes | ConvertTo-Json -Compress
        if ($sampled.Last -cne $prior) {return $false}
        $sampled.Controls=$boxes
        return $true
    }
    return $sampled.Controls
}

function Invoke-SettingsStep([string]$Button,[string]$Event='',[string]$View='Main',[string]$Focus='',[switch]$Secondary) {
    $controls=Get-SettingsFrame $View $Button $Focus
    $box=$controls[$Button]
    if ($Event) {
        $offset=[RevGroveProbe]::ReadRecords($events).Count
        $reply=[ordered]@{Control=$Button;Expected=$Event;First=$null}
        $report.Replies.Add($reply)
    }
    # Poll only reads. Use the verified frame once, even on slow machines.
    $probe.Click($box[0],$box[1],$Secondary.IsPresent)
    $report.Clicks.Add($Button)
    if ($Event) {
        Wait-SettingsCondition "$Button -> $Event" {
            $lines=[RevGroveProbe]::ReadRecords($events)
            for ($i=$offset; $i -lt $lines.Count; $i++) {
                if ($lines[$i] -cnotmatch '\t(repo-settings-(?:ready|preview-ready|rejected|applied)|repo-ignore-applied|write-(?:ok|error)|local-open)$') {continue}
                $reply.First=$Matches[1]
                if ($reply.First -cne $Event) {throw "$Button returned $($reply.First), expected $Event. Inspect $run."}
                # Successful and rejected writes both reload the checkout.
                if ($Button -in 'repo-settings-confirm','run-action') {
                    for ($j=$i+1; $j -lt $lines.Count; $j++) {
                        if ($lines[$j] -cmatch '\thistory-complete$') {return $true}
                    }
                    return $false
                }
                return $true
            }
            return $false
        }
    }
    if ($Event -eq 'repo-settings-preview-ready') {$null=Get-SettingsFrame Review}
    if ($Button -eq 'repo-settings-refresh') {
        $gap=$controls['repo-settings-close'][1] - $controls['repo-ignore-remove-0'][1]
        $null=Get-SettingsFrame Rules -PreviousGap $gap
    }
    if ($Button -in 'repo-settings-close','run-action') {$null=Get-SettingsFrame Main}
}

function Set-SettingsInput([string]$Button,[string]$Text) {
    if ($Button -eq 'commit-message') {
        $null=Get-SettingsFrame Commit -Focus $Button
    } else {
        $priorFocus=if ($Button -eq 'repo-email') {'repo-name'} else {''}
        Invoke-SettingsStep $Button -View Identity -Focus $priorFocus
        $null=Get-SettingsFrame Identity -Focus $Button
    }
    try {$probe.Text($Text)} catch {throw "Input dispatch failed for $Button"}
}

function Test-SettingsValue([string] $Actual, [string] $Expected, [string] $Label) {
    if ($Actual -cne $Expected) { throw "Failed $Label" }
    $report.Checks.Add($Label)
}

try {
    $null = Invoke-SettingsGit $repo @('init','--template=','-q','-b','main')
    [IO.File]::WriteAllText((Join-Path $repo 'tracked.txt'),'first')
    $null = Invoke-SettingsGit $repo @('add','--','tracked.txt')
    $local = Join-Path $repo '.git/config'
    $before = (Get-FileHash -LiteralPath $local).Hash
    $start = New-SettingsProcess $exe $repo
    $start.Environment['REVGROVE_DATA_DIR'] = $data
    $start.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $start.Environment['REVGROVE_TIMINGS'] = $events
    $probe.Start($start,$repo)
    $null = $probe.Child.Handle
    Wait-SettingsCondition 'new checkout opened' { (Get-SettingsEventCount 'history-complete') -ge 1 }
    Invoke-SettingsStep 'action-menu'
    Invoke-SettingsStep 'repo-settings' 'repo-settings-ready' Menu
    Set-SettingsInput 'repo-name' '临时 作者'
    Set-SettingsInput 'repo-email' 'author+test@example.invalid'
    Invoke-SettingsStep 'repo-settings-preview' 'repo-settings-preview-ready' Identity 'repo-email'
    Test-SettingsValue (Get-FileHash -LiteralPath $local).Hash $before 'identity preview is read-only'
    Invoke-SettingsStep 'repo-settings-confirm' 'repo-settings-applied' Review
    Test-SettingsValue (Invoke-SettingsGit $repo @('config','--local','user.name')) '临时 作者' 'local author'
    Test-SettingsValue (Invoke-SettingsGit $repo @('config','--local','user.email')) 'author+test@example.invalid' 'local mail'
    Invoke-SettingsStep 'repo-settings-close' -View Identity
    Invoke-SettingsStep 'local' 'local-open'
    Invoke-SettingsStep '提交已暂存的修改' -View Local
    Set-SettingsInput 'commit-message' 'First commit from the private settings fixture'
    Invoke-SettingsStep 'run-action' 'write-ok' Commit 'commit-message'
    Test-SettingsValue (Invoke-SettingsGit $repo @('log','-1','--format=%an <%ae>')) '临时 作者 <author+test@example.invalid>' 'first commit used the configured identity'

    $null = Invoke-SettingsGit $repo @('config','--local','extensions.worktreeConfig','true')
    $null = Invoke-SettingsGit $repo @('worktree','add','--quiet','--detach','--',$linked,'HEAD')
    $null = Invoke-SettingsGit $repo @('config','--worktree','user.name','Worktree Override')
    Invoke-SettingsStep 'action-menu'
    Invoke-SettingsStep 'repo-settings' 'repo-settings-ready' Menu
    Invoke-SettingsStep 'repo-clear-name' -View Identity
    Set-SettingsInput 'repo-name' '共享 作者'
    Invoke-SettingsStep 'repo-settings-endings' -View Identity -Focus 'repo-name'
    Invoke-SettingsStep 'repo-value-22' -View Endings
    Invoke-SettingsStep 'repo-value-32' -View Endings
    Invoke-SettingsStep 'repo-value-42' -View Endings
    Invoke-SettingsStep 'repo-settings-branches' -View Endings
    Invoke-SettingsStep 'repo-value-51' -View Branches
    Invoke-SettingsStep 'repo-value-93' -View Branches
    Invoke-SettingsStep 'repo-settings-preview' 'repo-settings-preview-ready' Branches
    Invoke-SettingsStep 'repo-settings-confirm' 'repo-settings-applied' Review
    Test-SettingsValue (Invoke-SettingsGit $repo @('config','user.name')) 'Worktree Override' 'worktree override preserved'
    Test-SettingsValue (Invoke-SettingsGit $repo @('config','--local','user.name')) '共享 作者' 'common repository value'
    Test-SettingsValue (Invoke-SettingsGit $linked @('config','user.name')) '共享 作者' 'linked worktree inherits common value'
    foreach ($expect in @(@('core.autocrlf','input'),@('core.eol','lf'),@('core.safecrlf','warn'),
                           @('pull.ff','only'),@('branch.main.rebase','merges'))) {
        Test-SettingsValue (Invoke-SettingsGit $linked @('config','--local',$expect[0])) $expect[1] $expect[0]
    }
    Invoke-SettingsStep 'repo-settings-endings' -View Branches
    Invoke-SettingsStep 'repo-value-23' -View Endings
    Invoke-SettingsStep 'repo-settings-preview' 'repo-settings-preview-ready' Endings
    $null = Invoke-SettingsGit $repo @('config','--local','core.eol','crlf')
    Invoke-SettingsStep 'repo-settings-confirm' 'repo-settings-rejected' Review
    Test-SettingsValue (Invoke-SettingsGit $repo @('config','--local','core.autocrlf')) 'input' 'stale configuration refused'
    Test-SettingsValue (Invoke-SettingsGit $repo @('config','--local','core.eol')) 'crlf' 'external setting preserved'
    Invoke-SettingsStep 'repo-settings-close' -View Endings
    $name = '本地 [1].tmp'
    foreach ($dir in $repo,$linked) {
        [IO.File]::WriteAllText((Join-Path $dir $name),'untouched')
    }
    $indexBefore = Invoke-SettingsGit $repo @('ls-files','--stage')
    Invoke-SettingsStep 'local' 'local-open'
    Invoke-SettingsStep 'file-0' -View Local -Secondary
    Invoke-SettingsStep 'ignore-local' 'repo-settings-ready' FileMenu
    Invoke-SettingsStep 'repo-ignore-add' 'repo-settings-preview-ready' Ignore
    $ignore = Join-Path $repo '.git/info/exclude'
    if (Test-Path -LiteralPath $ignore) {throw 'Ignore preview unexpectedly wrote a file.'}
    Invoke-SettingsStep 'repo-settings-confirm' 'repo-ignore-applied' Review
    foreach ($dir in $repo,$linked) {
        Test-SettingsValue (Invoke-SettingsGit $dir @('ls-files','--others','--exclude-standard','--',$name)) '' 'private ignore active in both checkouts'
        Test-SettingsValue ([IO.File]::ReadAllText((Join-Path $dir $name))) 'untouched' 'ignored file preserved'
    }
    [IO.File]::WriteAllText((Join-Path $repo '本地 1.tmp'),'not a wildcard match')
    if (!(Invoke-SettingsGit $repo @('ls-files','--others','--exclude-standard','--','本地 1.tmp'))) {
        throw 'Literal brackets selected a second file.'
    }
    $report.Checks.Add('literal brackets did not match another filename')
    Invoke-SettingsStep 'repo-ignore-remove-0' 'repo-settings-preview-ready' Rules
    [IO.File]::AppendAllText($ignore,'# independently updated' + [char]10)
    Invoke-SettingsStep 'repo-settings-confirm' 'repo-settings-rejected' Review
    Test-SettingsValue (Invoke-SettingsGit $repo @('ls-files','--others','--exclude-standard','--',$name)) '' 'stale rule removal blocked'
    Invoke-SettingsStep 'repo-settings-refresh' 'repo-settings-ready' Rules
    Invoke-SettingsStep 'repo-ignore-remove-0' 'repo-settings-preview-ready' Rules
    Invoke-SettingsStep 'repo-settings-confirm' 'repo-ignore-applied' Review
    Test-SettingsValue ([IO.File]::ReadAllText($ignore)) ('# independently updated' + [char]10) 'unrelated comment preserved'
    Test-SettingsValue (Invoke-SettingsGit $repo @('ls-files','--stage')) $indexBefore 'index unchanged'
    Test-SettingsValue (Get-FileHash -LiteralPath $config).Hash $globalBefore 'global config unchanged'
    if ((Test-Path -LiteralPath (Join-Path $repo '.gitignore')) -or
        (Test-Path -LiteralPath (Join-Path $repo 'unexpected-helper')) -or
        (Test-Path -LiteralPath "$local.lock") -or (Test-Path -LiteralPath "$ignore.lock")) {
        throw 'Unexpected project file, helper output or lock.'
    }
    Test-SettingsValue (Get-SettingsEventCount 'repo-settings-rejected') '2' 'only stale settings and stale rule removal rejected'
    Test-SettingsValue (Get-SettingsEventCount 'repo-settings-preview-ready') '6' 'each preview prepared once'
    Test-SettingsValue (Get-SettingsEventCount 'repo-settings-applied') '2' 'only approved settings saved'
    Test-SettingsValue (Get-SettingsEventCount 'repo-ignore-applied') '2' 'only approved ignore changes saved'
    Test-SettingsValue (Get-SettingsEventCount 'write-ok') '1' 'first commit submitted once'
    Invoke-SettingsStep 'repo-settings-close' -View Ignore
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
        if ($probe.Forced -or $report.ExitCode -ne 0) { $report.Passed = $false }
        $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8NoBOM
    }
}
if (!$report.Passed) {throw 'Settings smoke application did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks."
