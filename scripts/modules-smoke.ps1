#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $GitWithLfs,
    [ValidateRange(15,180)] [int] $TimeoutSeconds = 60
)

# Use a new application profile and a new local-only bare origin for each
# run. The optional second mode explicitly selects a Git that includes LFS.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Windows is required.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path "$PSScriptRoot\WindowProbe.cs" }
$root = Split-Path $PSScriptRoot
$tools = if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $root '.toolchain' }
$git = Join-Path $tools 'git\cmd\git.exe'
$client = $git
if ($GitWithLfs) {
    if (![IO.Path]::IsPathFullyQualified($GitWithLfs) -or [IO.Path]::GetFileName($GitWithLfs) -ne 'git.exe') {
        throw 'Pass the full path to an installed git.exe that includes git-lfs.'
    }
    $client = (Resolve-Path -LiteralPath $GitWithLfs).ProviderPath
}
$probe = [RevGroveProbe]::new()
$id = [guid]::NewGuid().ToString('N')
$run = Join-Path $root ".local\modules-smoke\$id"
$fixture = Join-Path ([IO.Path]::GetTempPath()) "sg-modules-window-$id"
$module = Join-Path $fixture 'component'
$server = Join-Path $fixture 'component.git'
$seed = Join-Path $fixture 'seed'
$repo = Join-Path $fixture 'parent'
$child = Join-Path $repo 'deps/子 module'
$profileDir = Join-Path $run 'data'
$homeDir = Join-Path $run 'home'
$template = Join-Path $run 'template'
$null = New-Item -ItemType Directory -Path $fixture, $run
$null = New-Item -ItemType Directory -Path $module, $seed, $profileDir, $homeDir, $template
$config = Join-Path $run 'empty.gitconfig'
$null = New-Item -ItemType File -Path $config
$exe = Join-Path $run 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$layout = Join-Path $run 'layout.json'
$events = Join-Path $run 'events.tsv'
$session = Join-Path $profileDir 'session.json'
@{ choices=@{git=$client} } | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $session -Encoding utf8NoBOM
$report = [ordered]@{
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Fixture = $fixture
    LfsEnabled = [bool]$GitWithLfs
    Checks = [Collections.Generic.List[string]]::new()
    Clicks = [Collections.Generic.List[string]]::new()
    ExitCode = $null
    Passed = $false
}
Write-Host "Artifacts $run"

function New-ModuleProcess([string] $Program, [string] $Directory) {
    $info = [Diagnostics.ProcessStartInfo]::new($Program)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WorkingDirectory = $Directory
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|REVGROVE_|SG_|SOURCEGIT_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['GIT_CEILING_DIRECTORIES'] = $fixture
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_CONFIG_GLOBAL'] = $config
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    $vars['GIT_LFS_SKIP_SMUDGE'] = '1'
    $vars['PATH'] = (Split-Path $git) + ';' + $vars['PATH']
    return $info
}

function Invoke-ModuleGit([string] $Directory, [string[]] $Arguments) {
    $dir = (Resolve-Path -LiteralPath $Directory).ProviderPath
    if ($dir -ne $fixture -and !$dir.StartsWith("$fixture\", [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Unexpected fixture path.'
    }
    $info = New-ModuleProcess $git $dir
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    $info.RedirectStandardError = $true
    foreach ($a in @('-c','user.name=Fixture','-c','user.email=fixture@example.invalid','-c','commit.gpgSign=false',
                      '-c','core.autocrlf=false','-c','core.hooksPath=.no-hooks') + $Arguments) {
        $info.ArgumentList.Add($a)
    }
    $childProcess = [Diagnostics.Process]::Start($info)
    try {
        $output = $childProcess.StandardOutput.ReadToEndAsync()
        $errorOutput = $childProcess.StandardError.ReadToEndAsync()
        $childProcess.WaitForExit()
        if ($childProcess.ExitCode) { throw "Fixture Git failed $($errorOutput.GetAwaiter().GetResult())" }
        return $output.GetAwaiter().GetResult().TrimEnd()
    } finally { $childProcess.Dispose() }
}

function Get-ModuleEventCount([string] $Name) {
    if (!(Test-Path -LiteralPath $events)) {return 0}
    $file = [IO.File]::Open($events,'Open','Read',[IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
    try {
        $reader = [IO.StreamReader]::new($file)
        try { return [regex]::Matches($reader.ReadToEnd(),"\t$Name(\r?\n|$)").Count }
        finally { $reader.Dispose() }
    } finally { $file.Dispose() }
}

function Get-ModuleRegion([string] $Name) {
    if (!(Test-Path -LiteralPath $layout)) { return $null }
    try { return ([RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable)[$Name] }
    catch [IO.IOException] { return $null }
}

function Wait-ModuleCondition([string] $Label,[scriptblock] $Check) {
    $end = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $end) {
        $probe.Observe()
        if ($probe.Child.HasExited) { throw "Test window exited while waiting for $Label" }
        if (& $Check) { $report.Checks.Add($Label); return }
        [Threading.Thread]::Sleep(70)
    }
    throw "Missing $Label. Inspect $run."
}

function Invoke-ModuleClick([string] $Name) {
    Wait-ModuleCondition "visible $Name" {
        $box = Get-ModuleRegion $Name
        $null -ne $box -and $box.Count -eq 4 -and $box[2] -gt 4 -and $box[3] -gt 4
    }
    $box = Get-ModuleRegion $Name
    if ($null -eq $box) {throw "Missing button $Name"}
    $probe.Click($box[0],$box[1],$false)
    $report.Clicks.Add($Name)
    [Threading.Thread]::Sleep(160)
}

function Invoke-ModuleStep([string] $Button,[string] $Event) {
    $prior = Get-ModuleEventCount $Event
    Invoke-ModuleClick $Button
    Wait-ModuleCondition "$Button -> $Event" { (Get-ModuleEventCount $Event) -gt $prior }
    [Threading.Thread]::Sleep(150)
}

function Confirm-ModulePlan([string] $ReadyEvent) {
    $prior = Get-ModuleEventCount $ReadyEvent
    Invoke-ModuleStep 'modules-confirm' 'modules-applied'
    Wait-ModuleCondition "reload $ReadyEvent" { (Get-ModuleEventCount $ReadyEvent) -gt $prior }
    [Threading.Thread]::Sleep(160)
}

function Test-ModuleEqual([string] $Actual, [string] $Expected, [string] $Label) {
    if ($Actual -cne $Expected) { throw "Failed $Label (expected $Expected, got $Actual)" }
    $report.Checks.Add($Label)
}

try {
    foreach($dir in $module,$seed) { $null = Invoke-ModuleGit $dir @('init','-q','-b','main') }
    [IO.File]::WriteAllText((Join-Path $module 'existing.txt'),'component v1')
    $null = Invoke-ModuleGit $module @('add','existing.txt')
    $null = Invoke-ModuleGit $module @('commit','-qm','initial component')
    $pin = Invoke-ModuleGit $module @('rev-parse','HEAD')
    $null = Invoke-ModuleGit $fixture @('clone','--bare','-q','--no-local','component','component.git')
    $null = Invoke-ModuleGit $seed @('submodule','add','-q','--name','alias.with.dots','--',$server,'deps/子 module')
    $body = [Text.Encoding]::UTF8.GetBytes('fixture')
    $oid = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($body)).ToLowerInvariant()
    $lines = @('version https://git-lfs.github.com/spec/v1',"oid sha256:$oid","size $($body.Length)","")
    [IO.File]::WriteAllText((Join-Path $seed 'asset.bin'),($lines -join [char]10))
    [IO.File]::WriteAllText((Join-Path $seed '.gitattributes'),"*.bin filter=lfs diff=lfs merge=lfs -text" + [char]10)
    $null = Invoke-ModuleGit $seed @('add','--','asset.bin','.gitattributes')
    $null = Invoke-ModuleGit $seed @('commit','-qm','superproject')
    $null = Invoke-ModuleGit $fixture @('clone','--bare','-q','--no-local','seed','parent.git')
    $null = Invoke-ModuleGit $fixture @('clone','--no-recurse-submodules','-q','--no-local','parent.git','parent')
    $store = Join-Path $repo ".git/lfs/objects/$($oid.Substring(0,2))/$($oid.Substring(2,2))"
    $null = New-Item -ItemType Directory -Path $store
    [IO.File]::WriteAllBytes((Join-Path $store $oid), $body)
    $large = Join-Path $repo 'zz-large.iso'
    $stream = [IO.File]::Create($large)
    try { $stream.SetLength(10MB + 4) } finally { $stream.Dispose() }
    $originalMtime = [IO.File]::GetLastWriteTimeUtc($large)
    $attr = Join-Path $repo '.gitattributes'
    $priorAttr = (Get-FileHash -LiteralPath $attr).Hash
    $staged = Invoke-ModuleGit $repo @('ls-files','--stage')

    $start = New-ModuleProcess $exe $repo
    $start.Environment['REVGROVE_DATA_DIR'] = $profileDir
    $start.Environment['REVGROVE_TIMINGS'] = $events
    $start.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $probe.Start($start,$repo)
    $null = $probe.Child.Handle
    Wait-ModuleCondition 'initial history' { (Get-ModuleEventCount 'history-complete') -ge 1 }
    Invoke-ModuleClick 'action-menu'
    Invoke-ModuleStep 'lfs-open' 'lfs-ready'
    Wait-ModuleCondition 'indexed pointer available' { $null -ne (Get-ModuleRegion 'lfs-copy-oid') }
    Invoke-ModuleClick 'lfs-row-1'
    Invoke-ModuleClick 'lfs-rules'
    Wait-ModuleCondition 'first rule visible' { $null -ne (Get-ModuleRegion 'lfs-row-0') }
    if ($GitWithLfs) {
        Invoke-ModuleClick 'lfs-pattern'
        $probe.Text('*.psd')
        [Threading.Thread]::Sleep(180)
        Invoke-ModuleStep 'lfs-track' 'modules-preview-ready'
        Test-ModuleEqual (Get-FileHash -LiteralPath $attr).Hash $priorAttr 'preview did not touch attributes'
        Confirm-ModulePlan 'lfs-ready'
        Test-ModuleEqual (Invoke-ModuleGit $repo @('check-attr','filter','--','example.psd')) 'example.psd: filter: lfs' 'new extension is tracked'
        Invoke-ModuleClick 'lfs-row-1'
        Invoke-ModuleStep 'lfs-untrack' 'modules-preview-ready'
        Confirm-ModulePlan 'lfs-ready'
        Test-ModuleEqual (Get-FileHash -LiteralPath $attr).Hash $priorAttr 'attribute bytes restored'
        Invoke-ModuleClick 'lfs-files'
        Invoke-ModuleClick 'lfs-row-1'
        Invoke-ModuleStep 'lfs-track-file' 'modules-preview-ready'
        Confirm-ModulePlan 'lfs-ready'
        Test-ModuleEqual (Invoke-ModuleGit $repo @('check-attr','filter','--','zz-large.iso')) 'zz-large.iso: filter: lfs' 'literal file rule'
        Test-ModuleEqual (Invoke-ModuleGit $repo @('check-attr','filter','--','sub/zz-large.iso')) 'sub/zz-large.iso: filter: unspecified' 'literal rule did not affect nested counterpart'
    } else {
        if ((Get-ModuleRegion 'lfs-track') -or (Get-ModuleRegion 'lfs-untrack')) {
            throw 'Unexpected LFS write controls without the companion tool'
        }
        $report.Checks.Add('unavailable LFS keeps inventory read-only')
        Test-ModuleEqual (Get-FileHash -LiteralPath $attr).Hash $priorAttr 'no implicit LFS write'
    }
    Test-ModuleEqual (Invoke-ModuleGit $repo @('ls-files','--stage')) $staged 'no auto-staging'
    Test-ModuleEqual ([IO.File]::GetLastWriteTimeUtc($large).Ticks) $originalMtime.Ticks 'large file untouched'
    Invoke-ModuleClick 'modules-close'

    if (!$GitWithLfs) {
        Invoke-ModuleClick 'action-menu'
        Invoke-ModuleStep 'modules-open' 'submodules-ready'
        Invoke-ModuleClick 'module-row-0'
        Invoke-ModuleStep 'module-init' 'modules-preview-ready'
        $marker = Join-Path $child '.git'
        if (Test-Path -LiteralPath $marker) { throw 'Checkout occurred during init preview.' }
        Confirm-ModulePlan 'submodules-ready'
        if (Test-Path -LiteralPath $marker) { throw 'Init cloned a module unexpectedly.' }
        $report.Checks.Add('config initialization did not clone')
        Invoke-ModuleStep 'module-checkout' 'modules-preview-ready'
        Confirm-ModulePlan 'submodules-ready'
        Test-ModuleEqual (Invoke-ModuleGit $child @('rev-parse','HEAD')) $pin 'checked out the exact gitlink'
        Invoke-ModuleStep 'module-sync' 'modules-preview-ready'
        Confirm-ModulePlan 'submodules-ready'
        $null = Invoke-ModuleGit $child @('switch','-q','-c','detour')
        $null = Invoke-ModuleGit $child @('commit','--allow-empty','-qm','temporary branch')
        $detour = Invoke-ModuleGit $child @('rev-parse','HEAD')
        Invoke-ModuleStep 'modules-refresh' 'submodules-ready'
        Invoke-ModuleStep 'module-local' 'modules-preview-ready'
        Confirm-ModulePlan 'submodules-ready'
        Test-ModuleEqual (Invoke-ModuleGit $child @('rev-parse','HEAD')) $pin 'local-only update'
        Test-ModuleEqual (Invoke-ModuleGit $child @('rev-parse','detour')) $detour 'preserved child branch'
        [IO.File]::WriteAllText((Join-Path $child 'existing.txt'),'local edits')
        Invoke-ModuleStep 'modules-refresh' 'submodules-ready'
        Invoke-ModuleStep 'module-checkout' 'modules-failed'
        Test-ModuleEqual ([IO.File]::ReadAllText((Join-Path $child 'existing.txt'))) 'local edits' 'dirty checkout rejected'
        Invoke-ModuleStep 'module-diff' 'submodule-diff-ready'
        Wait-ModuleCondition 'working submodule patch painted' {
            (Get-ModuleRegion 'module-working-content') -and (Get-ModuleRegion 'modules-back')
        }
        $controls=@('module-diff-index','module-diff-work','modules-back')
        $initialBounds=@{}
        foreach ($control in $controls) {$initialBounds[$control]=(Get-ModuleRegion $control) -join ','}
        foreach ($side in 'index','work') {
            Invoke-ModuleClick "module-diff-$side"
            $visible=if ($side -eq 'index') {'module-index-empty'} else {'module-working-content'}
            $hidden=if ($side -eq 'index') {'module-working-content'} else {'module-index-empty'}
            Wait-ModuleCondition "submodule $side view painted" {
                (Get-ModuleRegion $visible) -and !(Get-ModuleRegion $hidden)
            }
            foreach ($control in $controls) {
                Test-ModuleEqual ((Get-ModuleRegion $control) -join ',') $initialBounds[$control] "stationary $control in $side view"
            }
        }
        Invoke-ModuleClick 'modules-back'
        Wait-ModuleCondition 'returned to the child module list' {
            (Get-ModuleRegion 'module-open-child') -and !(Get-ModuleRegion 'module-diff-work')
        }
        $prior = Get-ModuleEventCount 'repository-open'
        Invoke-ModuleStep 'module-open-child' 'submodule-opened'
        Wait-ModuleCondition 'child tab loaded' { (Get-ModuleEventCount 'repository-open') -gt $prior }
        Test-ModuleEqual (Invoke-ModuleGit $repo @('ls-files','--stage')) $staged 'superproject index unchanged'
    }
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
if (!$report.Passed) { throw 'Module smoke application did not close normally.' }
Write-Host "PASS $($report.Checks.Count) checks, $($report.Clicks.Count) clicks."
