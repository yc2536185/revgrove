#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string]$PreviousExe,
    [switch]$PassThru
)
# Exercise real old and new clients on the same throwaway session. Only a
# verified local release is used to seed it. Never use a user's saved profile.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
. "$PSScriptRoot\release-baselines.ps1"
$current=(Resolve-Path -LiteralPath $RustExe).Path
$version=(Get-Item -LiteralPath $current).VersionInfo.ProductVersion
if (!$PreviousExe) {$PreviousExe=(Get-SgPreviousImage $version).Path}
$previous=(Get-Item -LiteralPath $PreviousExe).VersionInfo.ProductVersion
$sameBase=$previous -ceq '0.4.4' -and $version -ceq '0.4.4' -and
    (Get-Item -LiteralPath $PreviousExe).VersionInfo.ProductName -ceq 'SourceGit Rust' -and
    (Get-Item -LiteralPath $current).VersionInfo.ProductName -ceq 'RevGrove'
if ($sameBase) {
    $expectedOld='06B099CBA6D957EB49E09A8E44E99BE38B5383BE5AA8AA26485E235F36412778'
    if ((Get-FileHash -LiteralPath $PreviousExe).Hash -cne $expectedOld) {throw 'Unverified import baseline.'}
} else {
    $expectedOld=Assert-SgReleaseImage $PreviousExe $previous
    if ([version]$previous -ge [version]$version) {throw 'Expected an older release as the profile source'}
}
$profileInputs=Get-SgProfileInputs
# The verified older executable creates this profile. In v0.3.0 through
# v0.4.2 its worktree group opens by default and a single click opens a tab.
$open=if ([version]$previous -lt [version]'0.4.3') {
    @('expect=wt-1','wt-1')
} else {
    @('side-group-0','expect=wt-1','double=wt-1')
}
$seed=$open+@('event=2,history-complete','overview','expect=library-1','pin-0',
    'edit-item-0','text=接续测试','key=9','text=旧版分组','library-save','tab-1','theme')
$dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $PreviousExe -Sample tabset -Steps $seed -NoCapture -ReportDirectory
if ((Get-FileHash -LiteralPath "$dir\revgrove.exe").Hash -cne $expectedOld) {throw 'Old program changed'}
$session="$dir\data\session.json"
[IO.File]::Copy($session,"$dir\session-$previous.json",$false)
$legacy=Get-Content -LiteralPath $session -Raw |ConvertFrom-Json
$oldSpace=$legacy.library.spaces[0]
if ($legacy.schema -ne 2 -or !$legacy.light -or $oldSpace.selected -ne 1 -or $oldSpace.tabs.Count -ne 2 -or
    $oldSpace.repos[0].alias -cne '接续测试' -or $oldSpace.repos[0].group -cne '旧版分组' -or !$oldSpace.repos[0].pinned) {throw 'Seed session did not save correct metadata'}
if ([version]$previous -ge [version]'0.4.0') {
    foreach ($path in $oldSpace.tabs) {
        $rows=@($oldSpace.repos | Where-Object {[IO.Path]::GetFullPath($_.path) -ceq [IO.Path]::GetFullPath($path)})
        if ($rows.Count -ne 1 -or !$rows[0].verified_root) {throw 'Seed checkout has no unique verified root'}
    }
}
$oldHash=(Get-FileHash -LiteralPath $session).Hash
$exe="$dir\upgrade.exe"
[IO.File]::Copy($current,$exe,$false)
$report=[ordered]@{
    Previous=$expectedOld;PreviousVersion=$previous;Current=(Get-FileHash -LiteralPath $exe).Hash
    CurrentVersion=$version;Original=$oldHash;Passed=$false;Windows=@();Inputs=$profileInputs
}
function Get-SourceState {
    $list=foreach ($item in '.git\HEAD','.git\index','.git\refs\heads\main','.git\config','main.rs','second.txt') {
        (Get-FileHash -LiteralPath "$dir\main\$item").Hash
    }
    $list+=(Get-FileHash -LiteralPath "$dir\feature\main.rs").Hash
    $list -join '|'
}
$before=Get-SourceState
function Wait-Profile([string] $Label, [scriptblock] $Check) {
    $until=$probe.Clock.ElapsedMilliseconds+30000
    do {
        $probe.Observe()
        try {if (& $Check) {return}} catch [IO.IOException] {}
        [Threading.Thread]::Sleep(50)
    } while ($probe.Clock.ElapsedMilliseconds -lt $until)
    throw "No $Label in $dir"
}
function Get-ProfileLayout {
    if (!(Test-Path -LiteralPath $layout)) {return @{}}
    [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
}
function Select-ProfileTab([int]$Index, [string]$Title) {
    $box=(Get-ProfileLayout)["tab-$Index"]
    $probe.Click($box[0],$box[1],$false)
    Wait-Profile "tab $Index" { ([string]$probe.Title).Contains($Title) }
}
function Invoke-ProfileWindow([int]$Round,[bool]$ReadOnly,[string]$Title) {
    $layout="$dir\profile-$Round.json"
    $events="$dir\profile-$Round.tsv"
    $info=[Diagnostics.ProcessStartInfo]::new($exe)
    $info.WorkingDirectory=$dir
    $info.UseShellExecute=$false
    $info.Environment['REVGROVE_DATA_DIR']="$dir\data"
    $info.Environment['HOME']="$dir\home"
    $info.Environment['REVGROVE_TIMINGS']=$events
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $probe=[RevGroveProbe]::new()
    try {
        $probe.Start($info,'',$ReadOnly)
        Wait-Profile "restored $Title" {
            $ui=Get-ProfileLayout
            ([string]$probe.Title).Contains($Title) -and $ui.Contains('tab-1') -and $ui.Contains('activity-open') -and
                ($ui.Contains('window-mode') -eq $ReadOnly) -and (Test-Path -LiteralPath $events) -and
                ([RevGroveProbe]::ReadShared($events) -match '\thistory-complete')
        }
        if ($ReadOnly) {
            $box=(Get-ProfileLayout)['theme']
            $probe.Click($box[0],$box[1],$false)
            if ($Round -eq 1) { Select-ProfileTab 0 '接续测试' }
        } else {
            Select-ProfileTab 0 '接续测试'
            Wait-Profile 'two warm tabs' { [regex]::Matches([RevGroveProbe]::ReadShared($events),'\thistory-complete').Count -eq 2 }
            Wait-Profile 'first selection saved before testing the idle write' {
                ([RevGroveProbe]::ReadShared($session)|ConvertFrom-Json).library.spaces[0].selected -eq 0
            }
            Select-ProfileTab 1 'feature'
            Wait-Profile 'selection saved after idle' {
                ([RevGroveProbe]::ReadShared($session)|ConvertFrom-Json).library.spaces[0].selected -eq 1
            }
            # Close immediately after selecting a warm tab, before the next
            # idle write. The final round must restore the last selection.
            Select-ProfileTab 0 '接续测试'
        }
        $status=$probe.CloseAndMeasure($false)
        $report.Windows+=@([ordered]@{Round=$Round;ReadOnly=$ReadOnly;Close=$status})
        if (!$status.Passed -or !$status.Requested) {throw "Unexpected profile exit $Round. $($status.Failure)"}
    } finally { $probe.Dispose() }
    if ($probe.Forced -or (Get-SourceState) -cne $before) {throw 'Forced close or altered sample repository'}
}
try {
    Invoke-ProfileWindow 1 $true 'feature'
    if ((Get-FileHash $session).Hash -cne $oldHash) {throw 'Read-only window replaced the old session'}
    Invoke-ProfileWindow 2 $false 'feature'
    $new=Get-Content -Raw -LiteralPath $session | ConvertFrom-Json
    $space=$new.library.spaces[0]
    $report.After=(Get-FileHash -LiteralPath $session).Hash
    if ($new.schema -ne $legacy.schema -or !$new.light -or $space.selected -ne 0 -or $space.tabs.Count -ne 2 -or
        !$space.repos[0].pinned -or $space.repos[0].group -cne '旧版分组' -or $space.repos[0].alias -cne '接续测试') {
        throw 'Lost existing names, group, pin, appearance or active tab'
    }
    foreach ($i in 0..1) {
        if ([IO.Path]::GetFullPath($space.tabs[$i]) -cne [IO.Path]::GetFullPath($oldSpace.tabs[$i])) {throw 'Tab path changed'}
    }
    foreach ($path in $space.tabs) {
        $rows=@($space.repos|Where-Object {[IO.Path]::GetFullPath($_.path) -ceq [IO.Path]::GetFullPath($path)})
        if ($rows.Count -ne 1 -or !$rows[0].verified_root) {throw 'Upgrade lost a verified checkout'}
        if ([version]$previous -ge [version]'0.4.0') {
            $binding={ $_.workspace -eq 0 -and [IO.Path]::GetFullPath($_.path) -ceq [IO.Path]::GetFullPath($path) }
            $old=@($legacy.tab_checkouts | Where-Object $binding)
            $saved=@($new.tab_checkouts | Where-Object $binding)
            if ($old.Count -ne 1 -or $saved.Count -ne 1 -or $old[0].sha256 -cnotmatch '^[0-9a-f]{64}$' -or
                $saved[0].sha256 -cne $old[0].sha256) {throw 'Verified tab identity changed across versions'}
        }
    }
    Invoke-ProfileWindow 3 $true '接续测试'
    if ((Get-FileHash $session).Hash -cne $report.After) {throw 'Read-only window replaced the upgraded session'}
    if ((Get-FileHash "$dir\session-$previous.json").Hash -cne $oldHash) {throw 'Old session copy changed'}
    if ((Get-FileHash -LiteralPath $exe).Hash -cne $report.Current -or
        (Get-FileHash -LiteralPath $current).Hash -cne $report.Current) {throw 'Upgrade image changed'}
    $finalInputs=Get-SgProfileInputs
    foreach ($name in $profileInputs.Keys) {
        if ($profileInputs[$name] -cne $finalInputs[$name]) {throw "Profile input changed during run $name"}
    }
    $report.Passed=$true
} finally {
    $report|ConvertTo-Json -Depth 5|Set-Content -LiteralPath "$dir\profile-compat.json" -Encoding utf8NoBOM
}
Write-Host "Profile images SHA256 $expectedOld $($report.Current)"
Write-Host "PASS v$previous session, read-only open, v$version save, idle and immediate close, read-only reopen, unchanged repository"
if ($PassThru) {Write-Output "$dir\profile-compat.json"}
