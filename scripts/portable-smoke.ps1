#Requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Bundle,
    [Parameter(Mandatory)][string] $GitExe,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string] $ExpectedSha256
)
# Test only the supplied, digest-verified ZIP on private Win32 desktops.
# No project environment or Rust installation is passed to a running client.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) {throw 'Windows x64 required'}
if (!('RevGroveProbe' -as [type])) {Add-Type -Path "$PSScriptRoot\WindowProbe.cs"}
$bundlePath=(Resolve-Path -LiteralPath $Bundle).Path
$git=(Resolve-Path -LiteralPath $GitExe).Path
if ((Split-Path $git -Leaf) -ine 'git.exe') {throw 'Pass the full trusted Git for Windows executable'}
$verify="$PSScriptRoot\verify-package.ps1"
$release=& $verify -Bundle $bundlePath -ExpectedSha256 $ExpectedSha256
$dir=Join-Path (Split-Path -Parent $PSScriptRoot) ('.local\portable-smoke\'+[guid]::NewGuid().ToString('N'))
$root=Join-Path $dir '应用 程序'
$repo=Join-Path $dir '本地 仓库'
$null=New-Item -ItemType Directory -Path $dir,$root,$repo,"$dir\home","$dir\empty"
Write-Host "Artifacts $dir"
[IO.Compression.ZipFile]::ExtractToDirectory($bundlePath,$root)
$package=Join-Path $root 'RevGrove-win-x64'
$exe=Join-Path $package 'revgrove.exe'
$checked=& $verify -Bundle $bundlePath -ExpectedSha256 $ExpectedSha256 -ExpandedRoot $package
if (!$checked.ExpandedChecked) {throw 'Check extracted files'}
$report=[ordered]@{Version=$release.Version; SHA256=$release.ExeSha256; Zip=$release.ZipSha256; Tests=@(); Passed=$false}

function New-PortableProcess([string]$File) {
    $info=[Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory=$dir
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $vars=$info.Environment
    foreach($key in @($vars.Keys)) {
        if ($key -match '^(?:GIT_|REVGROVE_|SG_|SOURCEGIT_|XDG_|CARGO|RUST|GPUI_|VSCMD_|VSINSTALLDIR|VCINSTALLDIR|CC$|CXX$|LIB$|INCLUDE$|LIBPATH$|RC_|AR$)') {
            $null=$vars.Remove($key)
        }
    }
    $vars['PATH']="$env:SystemRoot\System32;$env:SystemRoot"
    $vars['GIT_CONFIG_GLOBAL']='NUL'
    $vars['GIT_CONFIG_NOSYSTEM']='1'
    $vars['GIT_ATTR_NOSYSTEM']='1'
    $vars['GIT_TEMPLATE_DIR']="$dir\empty"
    $vars['GIT_ALLOW_PROTOCOL']='file'
    $vars['GIT_TERMINAL_PROMPT']='0'
    $vars['GIT_CEILING_DIRECTORIES']=$dir
    $vars['HOME']="$dir\home"
    return $info
}
function Invoke-PortableGit([string[]]$Arguments) {
    $info=New-PortableProcess $git
    $info.WorkingDirectory=$repo
    foreach ($arg in @('-c','user.name=Portable Test','-c','user.email=test@example.invalid','-c','core.autocrlf=false',
        '-c','core.hooksPath=.no-hooks','-c','commit.gpgsign=false','--no-optional-locks')+$Arguments) {
        $info.ArgumentList.Add($arg)
    }
    $info.RedirectStandardOutput=$true
    $p=[Diagnostics.Process]::Start($info)
    try {
        $out=$p.StandardOutput.ReadToEnd()
        $p.WaitForExit()
        if ($p.ExitCode) {throw 'Fixture command failed'}
        return $out.Trim()
    } finally { $p.Dispose() }
}
function Invoke-PortableWindow([string]$Mode) {
    $data=Join-Path $dir $Mode
    $null=New-Item -ItemType Directory -Path $data
    $session=Join-Path $data 'session.json'
    $layout=Join-Path $data 'layout.json'
    $events=Join-Path $data 'events.tsv'
    $info=New-PortableProcess $exe
    $info.Environment['REVGROVE_DATA_DIR']=$data
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_TIMINGS']=$events
    $argument=$repo
    $readonly=$true
    $expected='diff-ready'
    $initial=$null
    switch ($Mode) {
        'demo' { $argument='--demo' }
        'missing-git' {
            $expected=if ([version]$release.Version -ge [version]'0.4.0') {'checkout-unavailable'} else {'error Load'}
        }
        'configured' {
            @{schema=2;choices=@{git=$git};library=@{current=0;spaces=@(@{name='Portable';repos=@(@{path=$repo});tabs=@($repo);selected=0})}} |
                ConvertTo-Json -Depth 9 | Set-Content -LiteralPath $session -Encoding utf8NoBOM
            $initial=(Get-FileHash $session).Hash
            $argument='--new-window'
            $readonly=$false
        }
        'installed' { $info.Environment['PATH']=(Split-Path $git)+";"+$info.Environment['PATH'] }
        default {throw 'Unknown test'}
    }
    $probe=[RevGroveProbe]::new()
    $ready=$false
    try {
        $probe.Start($info,$argument,$readonly)
        do {
            $probe.Observe()
            if ($probe.Clock.ElapsedMilliseconds -gt 35000) {throw "Timed out $Mode $expected"}
            if ([IO.File]::Exists($layout) -and [IO.File]::Exists($events) -and $null -ne $probe.WindowMs) {
                try {
                    $ui=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
                    $log=[RevGroveProbe]::ReadShared($events)
                    $ready=$ui.Contains('window-mode') -and $ui.Contains('activity-open') -and
                        $log.Contains(([string][char]9)+$expected) -and
                        $(if ($Mode -eq 'missing-git') { $ui.Contains('problem') } else { $ui.Contains('commit-0') })
                } catch [IO.IOException] {}
            }
            [Threading.Thread]::Sleep(50)
        } while (!$ready)
        if ($readonly -and $ui.Contains('action-menu')) {throw "Unexpected writable action in $Mode"}
        if ($Mode -eq 'configured' -and !$ui.Contains('action-menu')) {throw 'Independent window must not act like a read-only window'}
        if ($Mode -eq 'missing-git') {
            if ($ui.Contains('commit-0') -or $ui.Contains('sync-push') -or $log -match '\t(repository-open|history-complete|diff-ready)') {
                throw 'Missing Git must not expose a loaded repository or transfer commands'
            }
        } elseif ($log -match '\t(error |checkout-unavailable)') {
            throw "Unexpected Git failure in $Mode"
        }
        if ($Mode -eq 'missing-git' -and $log.Contains($repo)) {throw 'Raw location written to timing log'}
        if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode -ne 0) {throw "Abnormal exit in $Mode"}
    } finally {$probe.Dispose()}
    if ($probe.Forced) {throw "Forced close in $Mode"}
    if ($initial) {
        if ((Get-FileHash $session).Hash -ne $initial) {throw 'Independent window changed the seeded profile'}
    } elseif (Test-Path $session) {throw "Unexpected shared session for $Mode"}
    $report.Tests+=@([ordered]@{ Mode=$Mode; Visible=$ready; Event=$expected; Forced=$probe.Forced })
    Write-Host "PASS $Mode ($expected)"
}

try {
    $report.Git=Invoke-PortableGit @('--version')
    $null=Invoke-PortableGit @('init','--quiet','-b','main','.')
    [IO.File]::WriteAllText("$repo\本地 文件.txt","便携包测试")
    $null=Invoke-PortableGit @('add','--','本地 文件.txt')
    $null=Invoke-PortableGit @('commit','-qm','临时样本')
    $head=Invoke-PortableGit @('rev-parse','HEAD')
    $index=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
    foreach($m in 'demo','missing-git','configured','installed') {Invoke-PortableWindow $m}
    if ((Get-FileHash -LiteralPath "$repo\.git\index").Hash -cne $index -or
        (Invoke-PortableGit @('rev-parse','HEAD')) -cne $head -or (Invoke-PortableGit @('status','--porcelain'))) {throw 'Unexpected repository change'}
    $null=& $verify -Bundle $bundlePath -ExpectedSha256 $ExpectedSha256 -ExpandedRoot $package
    $report.Passed=$true
} finally { $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath "$dir\results.json" -Encoding utf8NoBOM }
Write-Host 'PASS clean portable program, working folder, installed/configured Git and transient profiles'
