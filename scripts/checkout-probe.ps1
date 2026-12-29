#Requires -Version 7.2
[CmdletBinding()]
param(
    [ValidateSet('checkout','checkout-restart','checkout-advance','worktree-parity','index-flags','gitflow','submodule-edit','lfs-object','clone-options','object-cache','untracked-restore','stage-file','worktree-move-draft','related-scope','linked-open','branch-results','workspace-resume','workspace-refresh','worktree-path','snapshot-window','commit-copy','empty-preview','quick-id','desktop-navigation','workspace-transfer','workspace-relink','file-pair-patch','diff-profile','function-keys','worktree-filters','worktree-sort','history-neighbours','history-marks','workspace-tabs','tab-order','history-reveal','diff-adjacent','explorer','explorer-long','sidebar-gestures','branch-double','history-double')] [string] $Suite = 'checkout',
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

# Only newly created repositories on a private desktop. Tests use local
# scratch paths or their file:// equivalents. No network transports.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Run the checkout probe on Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path "$PSScriptRoot\WindowProbe.cs" }
$root = Split-Path $PSScriptRoot
$tools = if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $root '.toolchain' }
$git = Join-Path $tools 'git\cmd\git.exe'
$id = [guid]::NewGuid().ToString('N')
$run = Join-Path $root ".local\$Suite-smoke\$id"
$sample = Join-Path ([IO.Path]::GetTempPath()) "sg-$Suite-window-$id"
$repo = Join-Path $sample '中文 仓库'
$linked = Join-Path $sample 'linked'
$null = New-Item -ItemType Directory -Path $run, $sample
$null = New-Item -ItemType Directory -Path $repo, "$run\data", "$run\home", "$run\empty"
$exe = Join-Path $run 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$layout = Join-Path $run 'layout.json'
$events = Join-Path $run 'events.tsv'
$probe = [RevGroveProbe]::new()
$report = [ordered]@{
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Fixture = $sample
    Checks = [Collections.Generic.List[string]]::new()
    Clicks = [Collections.Generic.List[string]]::new()
    ExitCode = $null
    Passed = $false
}
Write-Host "Artifacts $run"

function New-CheckoutProcess([string] $Program) {
    $info = [Diagnostics.ProcessStartInfo]::new($Program)
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $repo
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|REVGROVE_|SG_|SOURCEGIT_|XDG_|EMAIL$)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = "$run\home"
    $vars['GIT_CONFIG_GLOBAL'] = 'NUL'
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = "$run\empty"
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_CEILING_DIRECTORIES'] = $sample
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    if ($Suite -eq 'object-cache') {
        $vars['TEMP'] = $vars['TMP'] = Join-Path $sample 'private-temp'
    }
    $vars['PATH'] = "$(Split-Path $git);$env:SystemRoot\System32;$env:SystemRoot"
    return $info
}

function Invoke-CheckoutGit([string[]] $Arguments) {
    $info = New-CheckoutProcess $git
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
        if ($child.ExitCode) { throw "Fixture Git failed ($($child.ExitCode)) $($err.GetAwaiter().GetResult())" }
        return $output.GetAwaiter().GetResult().TrimEnd()
    } finally { $child.Dispose() }
}

function Get-CheckoutCount([string] $Name) {
    if (!(Test-Path -LiteralPath $events)) { return 0 }
    return @([RevGroveProbe]::ReadRecords($events) | Where-Object { $_.EndsWith(([string][char]9) + $Name) }).Count
}

function Get-CheckoutRegion([string] $Name) {
    if (!(Test-Path -LiteralPath $layout)) { return $null }
    return ([RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable)[$Name]
}

function Wait-CheckoutCondition([string] $Label, [scriptblock] $Check) {
    $end = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $end) {
        $probe.Observe()
        try {
            if (& $Check) { $report.Checks.Add($Label); return }
        } catch [IO.IOException] {}
        [Threading.Thread]::Sleep(75)
    }
    throw "Missing $Label. $($probe.Diagnostics('checkout',$layout)). Inspect $run."
}

function Invoke-CheckoutClick([string] $Name, [switch] $Secondary, [Collections.IDictionary] $Timing, [switch] $Double) {
    if ($Double -and $Secondary) {throw 'Expected a primary double click.'}
    # Wait for stable geometry even if the preceding event was logged ahead of paint.
    Wait-CheckoutCondition "visible $Name" {
        $box = Get-CheckoutRegion $Name
        if (!$box -or $box.Count -ne 4 -or $box[2] -lt 4 -or $box[3] -lt 4) { return $false }
        [Threading.Thread]::Sleep(90)
        $next = Get-CheckoutRegion $Name
        if (!$next -or $next[0] -ne $box[0] -or $next[1] -ne $box[1]) { return $false }
        # Optional diagnostics exclude the geometry and settle waits.
        if ($null -ne $Timing) {
            $Timing.Step="send-$Name"
            $Timing.Point=@($next[0],$next[1])
            $Timing.TitleBefore=$probe.Title
            $Timing.SendStartMs=[math]::Round($probe.Clock.Elapsed.TotalMilliseconds,2)
        }
        try {
            if ($Double) { $probe.DoubleClick($next[0], $next[1]) }
            elseif ($Suite -eq 'diff-adjacent') { $probe.PlainClick($next[0], $next[1], $Secondary.IsPresent) }
            else { $probe.Click($next[0], $next[1], $Secondary.IsPresent) }
        }
        finally {
            if ($null -ne $Timing) {
                $Timing.SendEndMs=[math]::Round($probe.Clock.Elapsed.TotalMilliseconds,2)
                $Timing.SendDurationMs=[math]::Round($Timing.SendEndMs-$Timing.SendStartMs,2)
            }
        }
        return $true
    }
    if ($Double) { $report.Clicks.Add("double=$Name") } else { $report.Clicks.Add($Name) }
    [Threading.Thread]::Sleep(140)
}

function Invoke-CheckoutStep([string] $Button, [string] $Event, [switch] $Double) {
    $prior = Get-CheckoutCount $Event
    Invoke-CheckoutClick $Button -Double:$Double
    Wait-CheckoutCondition "$Button -> $Event" { (Get-CheckoutCount $Event) -gt $prior }
}

function Send-CheckoutFieldText([string] $Field, [string] $Action, [string] $Value) {
    # GPUI installs a newly focused input handler when the field is painted.
    # WM_CHAR is synchronous. An "open" event alone is not a paint barrier.
    $sample = @{ Previous = '' }
    Wait-CheckoutCondition "focused input painted inside $Field with $Action" {
        $frame = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $box = $frame[$Field]
        $button = $frame[$Action]
        $ready = $frame['text-input-ready']
        # Each rectangle is [center X, center Y, width, height]. A focused
        # input in a different pane cannot authorize this field's WM_CHAR.
        if (!$box -or !$button -or !$ready -or $box.Count -ne 4 -or $button.Count -ne 4 -or $ready.Count -ne 4 -or
            $box[2] -lt 4 -or $box[3] -lt 4 -or $button[2] -lt 4 -or $button[3] -lt 4 -or
            $ready[2] -le 0 -or $ready[3] -le 0 -or
            2*[math]::Abs($box[0]-$ready[0]) -ge $box[2]+$ready[2] -or
            2*[math]::Abs($box[1]-$ready[1]) -ge $box[3]+$ready[3]) {
            $sample.Previous = ''
            return $false
        }
        $position = ($box + $button + $ready) -join ','
        $same = $sample.Previous -ceq $position
        $sample.Previous = $position
        return $same
    }
    # Keep input outside the polling loop. Do not refocus or resend.
    $probe.Text($Value)
}

function Test-CheckoutValue([string] $Actual, [string] $Expected, [string] $Label) {
    if ($Actual -cne $Expected) { throw "Failed $Label (expected $Expected, got $Actual)" }
    $report.Checks.Add($Label)
}

function Open-CheckoutBranch([string] $FullName) {
    $names = Invoke-CheckoutGit @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/remotes')
    $index = [Array]::IndexOf(($names -split '\r?\n'), $FullName)
    if ($index -lt 0) { throw "Missing fixture ref $FullName" }
    Invoke-CheckoutStep 'manage-branches' 'refs-ready'
    Invoke-CheckoutClick "hub-row-$index"
}

function Confirm-Checkout([string] $Expect = 'write-ok') {
    $before = Get-CheckoutCount 'history-complete'
    Invoke-CheckoutStep 'plan-confirm' $Expect
    Wait-CheckoutCondition 'checkout refreshed after operation' { (Get-CheckoutCount 'history-complete') -gt $before }
}


function Start-CheckoutWindow([string] $Argument = $repo) {
    $start = New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR'] = if ($Suite -eq 'untracked-restore') { "$sample\profile" } else { "$run\data" }
    $start.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $start.Environment['REVGROVE_TIMINGS'] = $events
    $probe.Start($start,$Argument)
    Wait-CheckoutCondition 'private checkout opened' { (Get-CheckoutCount 'history-complete') -ge 1 }
}

function Close-CheckoutPhase([string]$Name) {
    # A single probe owns each phase. Preserve the three separate observations
    # even on a failed close. The native process can outlive its exit code.
    if (!$report.Contains('Closures')) { $report.Closures=[ordered]@{} }
    if (!$Name -or $report.Closures.Contains($Name)) { throw "Duplicate or empty window phase: $Name" }
    $status=$probe.CloseAndMeasure($false)
    $report.Closures[$Name]=$status
    if (!$status.Passed) {
        $report.Passed=$false
        throw "Window $Name failed to close. $($status.Failure) See $run."
    }
    return $status.FinalExitCode
}

function Restart-CheckoutReadOnly {
    if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode -ne 0) {
        throw 'The write-enabled fixture window did not close cleanly.'
    }
    $report.MainExitCode = $probe.Child.ExitCode
    $probe.Dispose()
    $script:probe = [RevGroveProbe]::new()
    $script:layout = "$run\readonly-layout.json"
    $script:events = "$run\readonly-events.tsv"
    Start-CheckoutWindow '--read-only'
}

function Stop-CheckoutWindow {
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
