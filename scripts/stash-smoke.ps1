#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $ProbeFile = (Join-Path $PSScriptRoot 'WindowProbe.cs'),
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 50
)

# Exercise the real GUI on a private Windows desktop. All Git writes stay
# in new, isolated fixtures. No system configuration or network is needed.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Use PowerShell on Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path $ProbeFile }
if (![RevGroveProbe].GetMethod('ReadRecords')) { throw 'The shared-read WindowProbe is required.' }
$root = Split-Path $PSScriptRoot
$tools = if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $root '.toolchain' }
$git = Join-Path $tools 'git\cmd\git.exe'
$id = [guid]::NewGuid().ToString('N')
$run = Join-Path $root ".local\stash-smoke\$id"
$sample = Join-Path ([IO.Path]::GetTempPath()) "sg-stash-window-$id"
$repo = Join-Path $sample '工作 仓库'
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
    name = Stash Test
    email = stash@example.invalid
[core]
    autocrlf = false
[commit]
    gpgSign = false
'@ | Set-Content -LiteralPath $config -Encoding utf8NoBOM
$probe = [RevGroveProbe]::new()
$report = [ordered]@{
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Fixture = $sample
    Checks = [Collections.Generic.List[string]]::new()
    Clicks = [Collections.Generic.List[string]]::new()
    Inputs = [Collections.Generic.List[string]]::new()
    ExitCode = $null
    Passed = $false
}
Write-Host "Artifacts $run"

function New-StashProcess([string] $Program, [string] $Directory) {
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

function Invoke-StashGit([string] $Directory, [string[]] $Arguments) {
    if ($Directory -notin @($repo,$linked)) { throw 'Not a stash fixture path.' }
    $info = New-StashProcess $git $Directory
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

function Wait-StashCondition([string] $Label, [scriptblock] $Check) {
    $end = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $end) {
        $probe.Observe()
        if ($probe.Child.HasExited) { throw "Stash window closed while waiting for $Label" }
        if (& $Check) { $report.Checks.Add($Label); return }
        [Threading.Thread]::Sleep(75)
    }
    throw "Missing $Label. Inspect $run."
}

function Wait-StashEvents([string] $Action, [int] $Offset, [string[]] $Expected) {
    # A watcher refresh can interleave with a request. Only a checkout load
    # after this write result satisfies its refresh barrier.
    Wait-StashCondition "$Action -> $($Expected -join ' -> ')" {
        if (!(Test-Path -LiteralPath $events)) { return $false }
        try { $records = [RevGroveProbe]::ReadRecords($events) }
        catch [IO.IOException] { return $false }
        if ($records.Count -lt $Offset) { throw "Truncated event log during $Action. Inspect $run." }
        $next = 0
        for ($n = $Offset; $n -lt $records.Count; $n++) {
            $event = ($records[$n] -split [char]9)[-1]
            if ($next -lt $Expected.Count -and $event -ceq $Expected[$next]) {
                $next++
            } elseif ($event -cin 'plan-ready','plan-rejected','plan-confirmed','stash-review-ready',
                'write-ok','write-error','stashes-ready','checkout-unavailable','error Load') {
                $wanted = if ($next -lt $Expected.Count) { $Expected[$next] } else { 'no further result' }
                throw "$Action received $event at event $($n+1), expected $wanted. Inspect $run."
            }
        }
        return $next -eq $Expected.Count
    }
}

# The sidebar and stash manager can both be reported behind a modal.
# Accept the required controls together in one stable, unobstructed frame.
function Get-StashControls {
    param(
        [ValidateSet('Closed','Manager','Create','Field','DropReview','Ready','Retry')]
        [string] $Stage,
        [string] $Button = ''
    )
    $modes = @('stash-scope-tracked','stash-scope-untracked','stash-scope-staged','stash-keep-index')
    $editor = @('plan-field-0','plan-preview')
    $review = @('plan-confirm','plan-retry','plan-back')
    $manager = @('close-hub','hub-stash','stash-restore-id')
    $show = @('plan-cancel')
    $hide = @()
    $focus = $Stage -in 'Create','Field'
    switch ($Stage) {
        'Closed' {
            $hide = $show + $editor + $review + $modes + $manager
            $show = @('manage-stash','commit-0')
        }
        'Manager' {
            $hide = $show + $editor + $review + $modes
            $show = $manager
        }
        'Create' { $show += $editor + $modes; $hide = $review + $manager }
        'Field' { $show += $editor; $hide = $review + $modes }
        'DropReview' {
            $show += 'plan-preview'
            $hide = $review + $modes + $manager + 'plan-field-0'
        }
        'Ready' { $show += 'plan-confirm'; $hide = $editor + $modes + 'plan-retry' }
        'Retry' { $show += 'plan-retry'; $hide = $editor + $modes + 'plan-confirm' }
    }
    if ($Button -and $Button -notin $show) { $show += $Button }
    if (!$focus) { $hide += 'text-input-ready' }
    $sampled = @{ Previous = ''; Controls = $null }
    Wait-StashCondition "stable $Stage [$Button] after $($report.Clicks.Count) clicks" {
        $previous = $sampled.Previous
        $sampled.Previous = ''
        if (!(Test-Path -LiteralPath $layout)) { return $false }
        try { $frame = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable }
        catch [IO.IOException] { return $false }
        foreach ($name in $hide) { if ($frame.Contains($name)) { return $false } }
        $boxes = [ordered]@{}
        foreach ($name in $show) {
            $box = $frame[$name]
            if (!$box -or $box.Count -ne 4 -or $box[2] -le 4 -or $box[3] -le 4) { return $false }
            $boxes[$name] = $box
        }
        if ($focus) {
            # The active handler appears at paint time. Allow one DIP for
            # independently rounded centers and dimensions in the probe.
            $field = $boxes['plan-field-0']
            $handler = $frame['text-input-ready']
            if (!$handler -or $handler.Count -ne 4 -or $handler[2] -le 4 -or $handler[3] -le 4 -or
                2*[Math]::Abs($handler[0]-$field[0]) + $handler[2] -gt $field[2]+2 -or
                2*[Math]::Abs($handler[1]-$field[1]) + $handler[3] -gt $field[3]+2) { return $false }
            $boxes['text-input-ready'] = $handler
        }
        $sampled.Previous = $boxes | ConvertTo-Json -Compress
        if ($previous -cne $sampled.Previous) { return $false }
        $sampled.Controls = $boxes
        return $true
    }
    return $sampled.Controls
}

function Invoke-StashClick([string] $Stage, [string] $Button, [string[]] $Expected = @()) {
    $controls = Get-StashControls $Stage $Button
    $box = $controls[$Button]
    if (!$box) { throw "Missing $Button in the checked $Stage frame." }
    $action = "$Stage/$Button"
    if ($report.Clicks.Count) { $action += " after $($report.Clicks[-1])" }
    if ($Expected.Count) { $offset = [RevGroveProbe]::ReadRecords($events).Count }
    $probe.Click($box[0], $box[1], $false)
    $report.Clicks.Add($Button)
    if ($Expected.Count) { Wait-StashEvents $action $offset $Expected }
}

function Send-StashField([ValidateSet('Create','Field')][string] $Stage, [string] $Value) {
    $controls = Get-StashControls $Stage 'plan-preview'
    # WM_CHAR is synchronous. No input or click is sent by any wait loop.
    $probe.Text($Value)
    $report.Inputs.Add("$($report.Clicks[-1]) length=$($Value.Length) field=$($controls['plan-field-0'] -join ',') handler=$($controls['text-input-ready'] -join ',')")
    Invoke-StashClick $Stage 'plan-preview' 'plan-ready'
}

function Test-StashValue([string] $Actual, [string] $Expected, [string] $Label) {
    if ($Actual -cne $Expected) { throw "Failed $Label (expected $Expected, got $Actual)" }
    $report.Checks.Add($Label)
}

function Open-StashList {
    Invoke-StashClick 'Closed' 'manage-stash' 'stashes-ready'
}

function Confirm-StashOperation([ValidateSet('write-ok','write-error','stash-review-ready')][string] $Expect = 'write-ok') {
    $sequence = @('plan-confirmed', $Expect)
    if ($Expect -eq 'stash-review-ready') { $sequence += 'write-ok' }
    Invoke-StashClick 'Ready' 'plan-confirm' ($sequence + 'repository-open' + 'history-complete')
    $stage = switch ($Expect) {
        'write-error' { 'Retry' }
        'stash-review-ready' { 'DropReview' }
        'write-ok' { 'Closed' }
    }
    $null = Get-StashControls $stage
}

function New-StashPreview([string] $Scope, [string] $Message) {
    Open-StashList
    Invoke-StashClick 'Manager' 'hub-stash'
    Invoke-StashClick 'Create' $Scope
    Send-StashField 'Create' $Message
}

function Get-StashStack {
    return Invoke-StashGit $repo @('stash','list','--format=%H')
}

function Test-StashMessage([string] $Expected) {
    # A blank message still permits creation. Check the real saved subject.
    $subject = Invoke-StashGit $repo @('log','-1','--format=%s','--encoding=UTF-8','refs/stash','--')
    Test-StashValue ($subject.EndsWith(": $Expected", [StringComparison]::Ordinal)) 'True' "saved stash message after $($report.Clicks.Count) clicks"
}

try {
    $null = Invoke-StashGit $repo @('init','--template=','-q','-b','main')
    $file = Join-Path $repo 'tracked'
    $ignored = Join-Path $repo 'ignored'
    $extraName = '中文 [1].txt'
    $extra = Join-Path $repo $extraName
    [IO.File]::WriteAllText($file,'base')
    [IO.File]::WriteAllText((Join-Path $repo '.gitignore'),'ignored' + [char]10)
    $null = Invoke-StashGit $repo @('add','--','tracked','.gitignore')
    $null = Invoke-StashGit $repo @('commit','-q','-m','initial')
    $null = Invoke-StashGit $repo @('worktree','add','--quiet','--detach','--',$linked,'HEAD')
    $base = Invoke-StashGit $repo @('rev-parse','HEAD')
    [IO.File]::WriteAllText($file,'index')
    $null = Invoke-StashGit $repo @('add','--','tracked')
    [IO.File]::WriteAllText($file,'work')
    [IO.File]::WriteAllText($extra,'before')
    [IO.File]::WriteAllText($ignored,'keep me')
    $start = New-StashProcess $exe $repo
    $start.Environment['REVGROVE_DATA_DIR'] = $data
    $start.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $start.Environment['REVGROVE_TIMINGS'] = $events
    $probe.Start($start,$repo)
    $null = $probe.Child.Handle
    Wait-StashEvents 'private checkout opened' 0 @('repository-open','history-complete')

    # A same-length untracked edit must invalidate the reviewed bytes.
    New-StashPreview 'stash-scope-untracked' '含未跟踪文件'
    Test-StashValue (Get-StashStack) '' 'creation preview only'
    [IO.File]::WriteAllText($extra,'after!')
    Confirm-StashOperation 'write-error'
    Test-StashValue (Get-StashStack) '' 'stale creation failed before writing'
    Test-StashValue ([IO.File]::ReadAllText($extra)) 'after!' 'stale creation left new bytes intact'
    Invoke-StashClick 'Retry' 'plan-retry' 'plan-ready'
    Confirm-StashOperation
    Test-StashMessage '含未跟踪文件'
    $first = Get-StashStack
    if ($first -notmatch '^(?:[0-9a-f]{40}|[0-9a-f]{64})$') { throw 'Expected exactly one stash.' }
    Test-StashValue (Invoke-StashGit $repo @('cat-file','blob','refs/stash^2:tracked')) 'index' 'saved staged bytes'
    Test-StashValue (Invoke-StashGit $repo @('cat-file','blob','refs/stash:tracked')) 'work' 'saved working bytes'
    Test-StashValue (Invoke-StashGit $repo @('cat-file','blob',("refs/stash^3:" + $extraName))) 'after!' 'saved untracked bytes'
    Test-StashValue ([IO.File]::Exists($extra)) 'False' 'untracked file moved only after confirmation'
    Test-StashValue ([IO.File]::ReadAllText($ignored)) 'keep me' 'ignored file preserved'
    Test-StashValue ([IO.File]::ReadAllText($file)) 'base' 'tracked worktree cleared'

    # Application completes before the dialog offers to preview a deletion.
    Open-StashList
    Invoke-StashClick 'Manager' 'stash-pop' 'plan-ready'
    Confirm-StashOperation 'stash-review-ready'
    Test-StashValue (Get-StashStack) $first 'apply retained original stash'
    Test-StashValue (Invoke-StashGit $repo @('cat-file','blob',':tracked')) 'index' 'restored staged bytes'
    Test-StashValue ([IO.File]::ReadAllText($file)) 'work' 'restored working bytes'
    Test-StashValue ([IO.File]::ReadAllText($extra)) 'after!' 'restored untracked file'
    Test-StashValue (Invoke-StashGit $repo @('rev-parse',"refs/revgrove/stash-recovery/$first")) $first 'durable recovery reference'
    Invoke-StashClick 'DropReview' 'plan-preview' 'plan-ready'
    Test-StashValue (Get-StashStack) $first 'separate delete preview does not mutate the stack'
    Confirm-StashOperation
    Test-StashValue (Get-StashStack) '' 'removed only after another confirmation'
    Open-StashList
    Invoke-StashClick 'Manager' 'stash-recover' 'plan-ready'
    Confirm-StashOperation
    Test-StashValue (Get-StashStack) $first 'recover directly from listed local reference'
    Test-StashValue ([IO.File]::ReadAllText($file)) 'work' 'store does not apply changed bytes again'

    New-StashPreview 'stash-keep-index' '保留暂存'
    Confirm-StashOperation
    Test-StashMessage '保留暂存'
    Test-StashValue (Invoke-StashGit $repo @('cat-file','blob',':tracked')) 'index' 'kept staged content'
    Test-StashValue ([IO.File]::ReadAllText($file)) 'index' 'working file matches retained index'
    New-StashPreview 'stash-scope-staged' '仅暂存'
    Confirm-StashOperation
    Test-StashMessage '仅暂存'
    Test-StashValue (Invoke-StashGit $repo @('cat-file','blob',':tracked')) 'base' 'only staged removed'
    Test-StashValue ([IO.File]::ReadAllText($extra)) 'after!' 'untracked file excluded from staged mode'
    [IO.File]::WriteAllText($file,'another tracked change')
    New-StashPreview 'stash-scope-tracked' '已跟踪'
    Confirm-StashOperation
    Test-StashMessage '已跟踪'
    Test-StashValue ([IO.File]::ReadAllText($extra)) 'after!' 'default mode excludes untracked files'

    # An independent edit below the same selector also invalidates deletion.
    Open-StashList
    Invoke-StashClick 'Manager' 'stash-pop' 'plan-ready'
    Confirm-StashOperation 'stash-review-ready'
    Invoke-StashClick 'DropReview' 'plan-preview' 'plan-ready'
    $top = Invoke-StashGit $repo @('rev-parse','refs/stash')
    $null = Invoke-StashGit $linked @('stash','drop','--','refs/stash@{1}')
    $other = Get-StashStack
    Confirm-StashOperation 'write-error'
    Test-StashValue (Get-StashStack) $other 'linked edit invalidated the full delete preview'
    Test-StashValue (Invoke-StashGit $repo @('rev-parse','refs/stash')) $top 'unchanged top was not removed'
    Invoke-StashClick 'Retry' 'plan-cancel'
    $null = Get-StashControls 'Closed'

    # A stash commit may be restored directly from an exact local reference.
    [IO.File]::WriteAllText((Join-Path $linked 'tracked'),'saved on a sibling checkout')
    $null = Invoke-StashGit $linked @('stash','push','-m','from linked')
    $saved = Invoke-StashGit $linked @('rev-parse','refs/stash')
    $null = Invoke-StashGit $linked @('tag','saved-snapshot',$saved)
    $linkedChange = [RevGroveProbe]::ReadRecords($events).Count
    $null = Invoke-StashGit $linked @('stash','drop')
    Wait-StashEvents 'observed linked stash removal' $linkedChange @('watch-full','repository-open','history-complete')
    Open-StashList
    Invoke-StashClick 'Manager' 'stash-restore-id'
    Send-StashField 'Field' 'refs/tags/saved-snapshot'
    Confirm-StashOperation
    Test-StashValue (Invoke-StashGit $repo @('rev-parse','refs/stash')) $saved 'store using an exact tag'
    Test-StashValue ([IO.File]::ReadAllText($file)) 'another tracked change' 'previously applied working bytes retained'

    # Move the current working edit into a new stash, then make a conflicting
    # commit on main. Restoration should create a new branch at the old base.
    New-StashPreview 'stash-scope-tracked' 'restore on original base'
    Confirm-StashOperation
    Test-StashMessage 'restore on original base'
    $beforeBranch = Get-StashStack
    [IO.File]::WriteAllText($file,'new unrelated tip')
    $null = Invoke-StashGit $repo @('add','--','tracked')
    $history = [RevGroveProbe]::ReadRecords($events).Count
    $null = Invoke-StashGit $repo @('commit','-q','-m','change the same path on main')
    Wait-StashEvents 'observed external main commit' $history @('watch-full','repository-open','history-complete')
    Open-StashList
    Invoke-StashClick 'Manager' 'stash-branch'
    Send-StashField 'Field' 'restore/临时'
    Confirm-StashOperation
    Test-StashValue (Invoke-StashGit $repo @('symbolic-ref','--short','HEAD')) 'restore/临时' 'new local branch'
    Test-StashValue (Invoke-StashGit $repo @('rev-parse','HEAD')) $base 'new branch starts at original stash base'
    Test-StashValue (Invoke-StashGit $repo @('cat-file','blob','refs/heads/main:tracked')) 'new unrelated tip' 'main intact'
    Test-StashValue ([IO.File]::ReadAllText($file)) 'another tracked change' 'applied on new branch'
    Test-StashValue (Get-StashStack) $beforeBranch 'branch operation retained the complete stack'
    Test-StashValue ([IO.File]::ReadAllText($ignored)) 'keep me' 'ignored file still intact'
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
if (!$report.Passed) {throw 'Stash smoke application did not close normally.'}
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks."
