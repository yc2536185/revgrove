#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $BaselineExe,
    [ValidateRange(100,512)] [int] $TabCount = 128,
    [ValidateRange(512,12000)] [int] $CatalogCount = 4096,
    [ValidateRange(1,25)] [int] $Samples = 5,
    [ValidateRange(0,60)] [int] $SwitchSamples = 0,
    [switch] $Profile,
    [switch] $CurrentFirst,
    [switch] $BaselineOnly
)

# Windows private desktop only. Generate unrelated catalog rows as metadata
# and every open tab as a real clean repository, all beneath a new temp root.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or $TabCount -ge $CatalogCount) { throw 'Use Windows and more catalog entries than tabs.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path "$PSScriptRoot\WindowProbe.cs" }
$root = Split-Path $PSScriptRoot
$tools = if ($env:REVGROVE_TOOLCHAIN_ROOT) { $env:REVGROVE_TOOLCHAIN_ROOT } else { Join-Path $root '.toolchain' }
$git = Join-Path $tools 'git\cmd\git.exe'
$id = [guid]::NewGuid().ToString('N')
$run = Join-Path $root ".local\workspace-scale\$id"
$fixture = Join-Path ([IO.Path]::GetTempPath()) "sg-tabs-$id"
$seed = Join-Path $fixture 'outside'
$null = New-Item -ItemType Directory -Path $run, $fixture
$null = New-Item -ItemType Directory -Path $seed, "$run\empty", "$run\home"
Write-Host "Artifacts $run"

function New-ScaleProcess([string] $Program, [string] $Directory) {
    $info = [Diagnostics.ProcessStartInfo]::new($Program)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WorkingDirectory = $Directory
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|REVGROVE_|SG_|SOURCEGIT_|XDG_|EMAIL$)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = "$run\home"
    $vars['PATH'] = "$(Split-Path $git);$env:SystemRoot\System32;$env:SystemRoot"
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_CONFIG_GLOBAL'] = 'NUL'
    $vars['GIT_TEMPLATE_DIR'] = "$run\empty"
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_CEILING_DIRECTORIES'] = $fixture
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    return $info
}
function Invoke-ScaleGit([string[]] $Arguments) {
    $info = New-ScaleProcess $git $seed
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    $info.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
    $child = [Diagnostics.Process]::Start($info)
    try {
        $out = $child.StandardOutput.ReadToEndAsync()
        $err = $child.StandardError.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Fixture Git failed $($err.GetAwaiter().GetResult())" }
        return $out.GetAwaiter().GetResult().TrimEnd()
    } finally { $child.Dispose() }
}

$null = Invoke-ScaleGit @('init','--quiet','--template=','-b','main')
[IO.File]::WriteAllText("$seed\tracked.txt", 'clean')
$null = Invoke-ScaleGit @('add','--','tracked.txt')
$null = Invoke-ScaleGit @('-c','user.name=Test','-c','user.email=test@example.invalid','commit','-q','-m','seed')
$tabs = @(foreach ($n in 1..$TabCount) {
    $path = Join-Path $fixture ('工作仓-{0:D4}' -f $n)
    Copy-Item -LiteralPath $seed -Destination $path -Recurse -Force
    $path
})
$groups = @(0..127 | ForEach-Object { '分组-{0:D3}' -f $_ })
$offset = $CatalogCount - $TabCount
$items = @(for ($n=0; $n -lt $CatalogCount; $n++) {
    $path = if ($n -ge $offset) { $tabs[$n-$offset] } elseif (!$n) { $seed } else { "$fixture\catalog-$n" }
    $title = if ($n -ge $offset) {
        ('窗口{0:D4} 这是一个很长的中文仓库别名，窗口变窄时仍然可以切换到这个标签页' -f ($n-$offset+1))
    } else { '目录项-{0:D5}' -f $n }
    @{path=$path; alias=$title; group=$groups[$n % $groups.Count]; pinned=($n -eq 0)}
})
$space = @{name='多仓库';repos=$items;tabs=$tabs;fixed=@($tabs[0],$tabs[1]);selected=($TabCount-1);groups=$groups}
$profileJson = @{schema=2;library=@{current=0;spaces=@($space)};warm_tabs=3} | ConvertTo-Json -Depth 8 -Compress

function Wait-Scale([string] $Label, [scriptblock] $Test) {
    $deadline = $probe.Clock.Elapsed.TotalSeconds + 45
    do {
        $probe.Observe()
        try { if (& $Test) { return } } catch [IO.IOException] {}
        [Threading.Thread]::Sleep(10)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline)
    throw "Timed out waiting for $Label. Inspect $dir"
}
function Get-ScaleLayout {
    if (![IO.File]::Exists($layout)) { return @{} }
    return [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
}
function Wait-ScaleToolbar([switch] $NeedNext) {
    # Resize can return before GPUI repaints. An old tab-next point can
    # land on the palette after a shrink. Check the rightmost button against
    # the current client in logical pixels before using any tab coordinates.
    $state=@{Last='';Frame=$null}
    Wait-Scale 'tab strip aligned with the resized client' {
        $prior=$state.Last
        $state.Last=''
        $client=$probe.ClientSizeDips()
        $v=Get-ScaleLayout
        $edge=$v['preferences']
        if (!$edge -or $edge.Count -ne 4) {return $false}
        $gap=$client[0]-$edge[0]-$edge[2]/2
        if ($gap -lt -1 -or $gap -gt 16) {return $false}
        $signature=$client -join ','
        $keys=@('overview','open','preferences')
        if ($NeedNext) {$keys+='tab-next'}
        foreach($key in $keys) {
            $b=$v[$key]
            if (!$b -or $b.Count -ne 4 -or $b[2] -lt 10 -or $b[3] -lt 10 -or
                $b[0]-$b[2]/2 -lt -1 -or $b[0]+$b[2]/2 -gt $client[0]+1 -or
                $b[1] -lt 0 -or $b[1] -ge $client[1]) {return $false}
            $signature+='/'+($b -join ',')
        }
        $state.Last=$signature
        if ($prior -cne $signature) {return $false}
        $state.Frame=$v
        return $true
    }
    return $state.Frame
}
function Invoke-ScaleClick([string] $Key, [switch] $Secondary) {
    Wait-Scale $Key { (Get-ScaleLayout).Contains($Key) }
    $region = (Get-ScaleLayout)[$Key]
    $probe.Click($region[0],$region[1],$Secondary.IsPresent)
}
function Get-ScaleEvents([string] $Event) {
    if (![IO.File]::Exists($events)) { return 0 }
    return @([RevGroveProbe]::ReadRecords($events) | Where-Object { $_.EndsWith(([string][char]9) + $Event) }).Count
}
function Measure-ScaleLayout([string] $Key, [string] $Shown, [bool] $Visible) {
    $box = (Get-ScaleLayout)[$Key]
    if (!$box) { throw "Missing control $Key" }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $probe.Click($box[0],$box[1],$false)
    # Compare successive layouts. This includes GPUI processing, the layout
    # export and this polling interval. It is not GPU presentation latency.
    do {
        try {
            $text = [RevGroveProbe]::ReadShared($layout)
            # v0.2.0 does not expose its search input as catalog-search.
            # Both versions expose the all-repositories filter as view-0.
            if ($text.Contains('"view-0"') -and ($text.Contains('"' + $Shown + '"') -eq $Visible)) {
                return [Math]::Round($clock.Elapsed.TotalMilliseconds,2)
            }
        } catch [IO.IOException] {}
        [Threading.Thread]::Sleep(2)
    } while ($clock.Elapsed.TotalSeconds -lt 45 -and !$probe.Child.HasExited)
    throw "Missing layout transition from $Key in $dir"
}
function Get-ScaleMedian([double[]] $Values) {
    $ordered = @($Values | Sort-Object)
    $center = [int][Math]::Floor($ordered.Count / 2)
    if ($ordered.Count % 2) { return $ordered[$center] }
    return [Math]::Round(($ordered[$center-1] + $ordered[$center]) / 2,2)
}
function Test-ScaleActive([int] $Number) {
    $idx = $Number - 1
    $expected = '窗口{0:D4}' -f $Number
    Wait-Scale "active tab $Number" {
        $regions = Get-ScaleLayout
        $box = $regions["tab-$idx"]
        $probe.Title.Contains($expected) -and $box -and $box[2] -ge 100 -and
            $box[3] -ge 29 -and $box[0]+$box[2]/2 -le $regions['open'][0] -and
            ($Number -le 2 -or $regions.Contains("remove-$idx"))
    }
    $record.Checks.Add("active $Number with full tab and visible navigation")
}
# Alternate the first and last loaded tabs. Require the matching window title
# and both the newly visible tab and a layout that no longer includes the old
# one. No focus, clipboard or mouse input goes to the user's desktop.
function Measure-ScaleSwitch([bool] $First) {
    $key=if($First){'tab-next'}else{'tab-prev'}
    $number=if($First){1}else{$TabCount}
    $want='"tab-'+($number-1)+'"'
    $away=if($First){'"tab-'+($TabCount-1)+'"'}else{'"tab-0"'}
    $box=(Get-ScaleLayout)[$key]
    if (!$box){throw "Missing large tab strip $key"}
    $expected='窗口{0:D4}' -f $number
    $clock=[Diagnostics.Stopwatch]::StartNew()
    $probe.Click($box[0],$box[1],$false)
    do {
        $probe.Observe()
        try {
            $text=[RevGroveProbe]::ReadShared($layout)
            if ($text.Contains($want) -and !$text.Contains($away) -and $probe.Title.Contains($expected)) {
                return [Math]::Round($clock.Elapsed.TotalMilliseconds,2)
            }
        } catch [IO.IOException] {}
        [Threading.Thread]::Sleep(2)
    }while ($clock.Elapsed.TotalSeconds -lt 30)
    throw "Switch did not reveal $expected at $dir"
}

function Read-ScaleTabMenu {
    $v=Get-ScaleLayout
    if (!$v.Contains('tab-others')) {return}
    $rows=[ordered]@{}
    foreach ($name in 'tab-copy','tab-explorer','tab-terminal','tab-close','tab-others') {
        $key=$name
        if (!$v.Contains($key) -and $name -in 'tab-explorer','tab-terminal') {$key="$name-unavailable"}
        $box=$v[$key]
        if (!$box -or $box.Count -ne 4 -or $box[2] -lt 10 -or $box[3] -lt 20) {
            throw "Missing reserved tab menu row $name. Refusing the click."
        }
        if ($rows.Count) {
            $prior=@($rows.Values)[-1]
            if ($box[0] -ne $prior[0] -or $box[2] -ne $prior[2] -or
                [Math]::Abs($box[1]-$prior[1]-30) -gt 1) {throw "Tab menu reflow at $key"}
        }
        $rows[$key]=$box
    }
    return $rows
}

function Test-ScaleNavigation {
    Test-ScaleActive $TabCount
    # A parked tab has no checkout identity yet. Its tool rows must not
    # move the close actions or expose the tool command IDs.
    Invoke-ScaleClick "tab-$($TabCount-2)" -Secondary
    Wait-Scale 'menu on unopened neighbour' { (Get-ScaleLayout).Contains('tab-others') }
    $parked=Read-ScaleTabMenu
    if (!$parked['tab-terminal-unavailable'] -or !$parked['tab-explorer-unavailable']) {
        throw 'An unverified neighbour exposed an external command.'
    }
    $record.ParkedMenu=$parked
    $probe.Key(27)
    Wait-Scale 'parked menu closed' { !(Get-ScaleLayout).Contains('tab-pin') }
    Invoke-ScaleClick 'tab-next'
    Test-ScaleActive 1
    Invoke-ScaleClick 'tab-prev'
    Test-ScaleActive $TabCount
    Invoke-ScaleClick 'tab-jump'
    Wait-Scale 'tab picker' { (Get-ScaleLayout).Contains('dismiss-palette') }
    $probe.Text('73')
    Wait-Scale 'unique numeric tab' { $v=Get-ScaleLayout; $v.Contains('palette-row-0') -and !$v.Contains('palette-row-1') }
    $probe.Key(13)
    Test-ScaleActive 73
    Invoke-ScaleClick 'palette'
    Wait-Scale 'generic picker ready for text' { (Get-ScaleLayout).Contains('dismiss-palette') }
    $probe.Text(':窗口0017 ' + $groups[($offset+16) % $groups.Count])
    Wait-Scale 'unique alias in the regular palette' { $v=Get-ScaleLayout; $v.Contains('palette-row-0') -and !$v.Contains('palette-row-1') }
    $probe.Key(13)
    Test-ScaleActive 17
    Invoke-ScaleClick 'tab-jump'
    Wait-Scale 'current tab in the picker' { (Get-ScaleLayout).Contains('palette-row-16') }
    $probe.Key(40)
    $probe.Key(13)
    Test-ScaleActive 18
    $wide = (Get-ScaleLayout)['open'][0]
    $probe.Resize(895,680)
    $narrow = Wait-ScaleToolbar -NeedNext
    if ($narrow['open'][0] -ge $wide) {throw 'Expected a narrower toolbar'}
    Test-ScaleActive 18
    $box = (Get-ScaleLayout)['tab-17']
    $null = $probe.WheelAt($box[0],$box[1],-10)
    Wait-Scale 'wheel reveals later tabs' { @((Get-ScaleLayout).Keys | Where-Object { $_ -match '^tab-(\d+)$' -and [int]$Matches[1] -gt 19 }).Count }
    Test-ScaleActive 18
    Invoke-ScaleClick 'tab-jump'
    Wait-Scale 'narrow picker ready for text' { (Get-ScaleLayout).Contains('dismiss-palette') }
    $probe.Text([string]$TabCount)
    Wait-Scale 'last tab selected by number' { $v=Get-ScaleLayout; $v.Contains('palette-row-0') -and !$v.Contains('palette-row-1') }
    $probe.Key(13)
    Test-ScaleActive $TabCount
    Invoke-ScaleClick "tab-$($TabCount-1)" -Secondary
    Wait-Scale 'menu on last tab' { (Get-ScaleLayout).Contains('tab-others') }
    $firstMenu=Read-ScaleTabMenu
    $record.MenuOpened=$firstMenu
    $other=$firstMenu['tab-others']
    Wait-Scale 'stable close action after loading the checkout' {
        $menu=Read-ScaleTabMenu
        if (!$menu -or ($other -join ',') -cne ($menu['tab-others'] -join ',')) {
            throw 'Close Others moved during checkout loading. Refusing the click.'
        }
        if ($menu['tab-terminal'] -and $menu['tab-explorer']) {
            $record.MenuReady=$menu
            return $true
        }
    }
    # Always use the original point, never a new measurement or a retry.
    $probe.Click($other[0],$other[1],$false)
    Wait-Scale 'only pinned tabs and current tab remain' {
        $v=Get-ScaleLayout
        $v.Contains('tab-2') -and !$v.Contains('tab-3') -and !$v.Contains('tab-jump') -and !$v.Contains('remove-0') -and !$v.Contains('remove-1')
    }
    $record.Checks.Add('close others kept both pins and current tab')
    if ((Get-ScaleEvents 'tab-tool-check') -or (Get-ScaleEvents 'tab-terminal-started') -or
        (Get-ScaleEvents 'tab-explorer-requested')) {throw 'Close Others requested an external program.'}
    $record.Checks.Add('tab menu kept both tool slots and launched no external program')
}

function Invoke-ScaleWindow([string] $Name, [string] $Executable, [switch] $Before, [switch] $ReadOnly) {
    $dir = Join-Path $run $Name
    $null = New-Item -ItemType Directory -Path "$dir\data"
    $exe = "$dir\revgrove.exe"
    Copy-Item -LiteralPath $Executable -Destination $exe
    $session = "$dir\data\session.json"
    [IO.File]::WriteAllText($session,$profileJson)
    $layout = "$dir\layout.json"
    $events = "$dir\events.tsv"
    $info = New-ScaleProcess $exe $dir
    $info.Environment['REVGROVE_DATA_DIR'] = "$dir\data"
    $info.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $info.Environment['REVGROVE_TIMINGS'] = $events
    if ($Profile) { $info.Environment['REVGROVE_DIAGNOSTICS_DIR'] = $dir }
    $probe = [RevGroveProbe]::new()
    $record = [ordered]@{
        SHA256=(Get-FileHash -LiteralPath $exe).Hash
        Tabs=$TabCount
        Entries=$CatalogCount
        Groups=$groups.Count
        Samples=$Samples
        CurrentFirst=[bool]$CurrentFirst
        Fixture=$fixture
        Checks=[Collections.Generic.List[string]]::new()
        Passed=$false
        ExitCode=$null
    }
    try {
        $probe.Start($info,$(if ($ReadOnly) {'--read-only'} else {''}))
        Wait-Scale 'initial history and toolbar' {
            (Get-ScaleEvents 'history-complete') -ge 1 -and (Get-ScaleLayout).Contains('overview')
        }
        $record.FirstHistoryMs=[Math]::Round($probe.Clock.Elapsed.TotalMilliseconds,2)
        $record.FirstWindowMs=[Math]::Round($probe.WindowMs,2)
        $record.Scale=$probe.PixelScale()
        $probe.Resize(1360,840)
        $first = Wait-ScaleToolbar -NeedNext:$ReadOnly
        $record.RestoredTab=$first["tab-$($TabCount-1)"]
        $record.ToolbarClient=$probe.ClientSizeDips()
        $record.ToolbarRight=$first['preferences']
        if ($ReadOnly) {
            if ($first.Contains('action-menu') -or $first.Contains('connect-init') -or $first.Contains('connect-clone')) {
                throw 'Read-only window exposed a write action.'
            }
            Test-ScaleActive $TabCount
            $next=(Wait-ScaleToolbar -NeedNext)['tab-next']
            $record.NextButton=$next
            $probe.Click($next[0],$next[1],$false)
            Test-ScaleActive 1
        } else {
            Invoke-ScaleClick 'overview'
            Wait-Scale 'overview with an outside pinned item' { (Get-ScaleLayout).Contains('library-0') }
            [Threading.Thread]::Sleep(900)
            $durations = [ordered]@{ OpenFilter=@(); AllFilter=@(); Palette=@() }
            foreach ($round in 0..$Samples) {
                $openMs = Measure-ScaleLayout 'view-2' 'library-0' $false
                $allMs = Measure-ScaleLayout 'view-0' 'library-0' $true
                $paletteMs = Measure-ScaleLayout 'palette' 'dismiss-palette' $true
                $probe.Key(27)
                Wait-Scale 'palette dismissed' { !(Get-ScaleLayout).Contains('dismiss-palette') }
                if ($round) {
                    $durations.OpenFilter += $openMs
                    $durations.AllFilter += $allMs
                    $durations.Palette += $paletteMs
                }
            }
            $record.LayoutMs=$durations
            $record.MedianMs=[ordered]@{}
            foreach ($key in $durations.Keys) { $record.MedianMs[$key]=Get-ScaleMedian $durations[$key] }
            $record.Checks.Add('open and all filters and palette with one warmup')
            $record.ProcessMiB=[Math]::Round($probe.Child.WorkingSet64/1MB,2)
            if ($Profile) {
                [IO.File]::WriteAllText("$dir\snapshot.request",'metrics')
                Wait-Scale 'GPUI diagnostic frame (use a diagnostics build)' { ![IO.File]::Exists("$dir\snapshot.request") }
                $record.GPUI=[RevGroveProbe]::ReadShared("$dir\frame.json") | ConvertFrom-Json
            }
            Invoke-ScaleClick 'overview'
            Wait-Scale 'back to repository' { (Get-ScaleLayout).Contains('history') }
            if ($SwitchSamples) {
                $null=Measure-ScaleSwitch $true
                Wait-Scale 'first tab data' { (Get-ScaleEvents 'history-complete') -ge 2 }
                $null=Measure-ScaleSwitch $false
                [Threading.Thread]::Sleep(1000)
                $samplesMs=[Collections.Generic.List[double]]::new()
                $changes=0
                $stamp=[IO.File]::GetLastWriteTimeUtc($session)
                foreach ($round in 1..$SwitchSamples) {
                    foreach ($direction in $true,$false) {
                        $samplesMs.Add((Measure-ScaleSwitch $direction))
                        $updated=[IO.File]::GetLastWriteTimeUtc($session)
                        if ($updated -ne $stamp) {$changes++;$stamp=$updated}
                    }
                }
                $record.SessionChangesDuringSwitches=$changes
                $record.LayoutMs.TabSwitch=$samplesMs
                $record.MedianMs.TabSwitch=Get-ScaleMedian $samplesMs.ToArray()
                $record.Checks.Add("Switched the same two warm tabs $($samplesMs.Count) times")
                if (!$Before) {
                    $null=Measure-ScaleSwitch $true
                    Wait-Scale 'selected tab persisted while idle' {
                        $p=[RevGroveProbe]::ReadShared($session)|ConvertFrom-Json
                        $p.library.spaces[0].selected -eq 0
                    }
                    $null=Measure-ScaleSwitch $false
                    $record.Checks.Add('idle selection reached disk')
                }
            }
            if (!$Before) { Test-ScaleNavigation }
        }
        if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000)) { throw "Could not close $Name" }
        $record.ExitCode=$probe.Child.ExitCode
        if ($record.ExitCode -ne 0) { throw "Unexpected exit $($record.ExitCode)" }
        if ($ReadOnly) {
            if ([IO.File]::ReadAllText($session) -cne $profileJson) { throw 'Read-only launch rewrote session metadata.' }
            $record.Checks.Add('read-only launch preserved the original session bytes')
        } elseif (!$Before) {
            $saved = ([IO.File]::ReadAllText($session) | ConvertFrom-Json).library.spaces[0]
            # Git for Windows reports '/' while the seeded profile uses '\'.
            if ($saved.tabs.Count -ne 3 -or $saved.selected -ne 2 -or [IO.Path]::GetFullPath($saved.tabs[2]) -cne $tabs[-1] -or
                $saved.fixed.Count -ne 2 -or [IO.Path]::GetFullPath($saved.tabs[0]) -cne $tabs[0] -or [IO.Path]::GetFullPath($saved.tabs[1]) -cne $tabs[1] -or
                [IO.Path]::GetFullPath($saved.fixed[0]) -cne $tabs[0] -or [IO.Path]::GetFullPath($saved.fixed[1]) -cne $tabs[1] -or
                $saved.repos.Count -ne $CatalogCount -or $saved.groups.Count -ne $groups.Count) { throw 'Wrong tabs or catalog after closing neighbors.' }
            if (@([RevGroveProbe]::ReadRecords($events) | Where-Object { $_ -match '\thistory-complete$' }).Count -gt 7) {
                throw 'Closing neighbors started redundant history loads.'
            }
            $record.Checks.Add('persisted selection, tab order, pins and catalog verified')
        }
        $record.Passed=$true
    } catch {
        $record.Failure=$_.Exception.Message
        throw
    } finally {
        $probe.Dispose()
        $record.Forced=$probe.Forced
        if ($probe.Forced) { $record.Passed=$false }
        $record | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$dir\results.json" -Encoding utf8NoBOM
    }
    if (!$record.Passed) { throw "Scale window failed $Name" }
    if (!$ReadOnly) { Write-Host "$Name click-to-layout medians (ms) $($record.MedianMs | ConvertTo-Json -Compress)" }
}

if ($BaselineExe -and !$CurrentFirst) { Invoke-ScaleWindow 'before' $BaselineExe -Before }
Invoke-ScaleWindow 'current' $RustExe -Before:$BaselineOnly
if ($BaselineExe -and $CurrentFirst) { Invoke-ScaleWindow 'before' $BaselineExe -Before }
if (!$BaselineOnly) { Invoke-ScaleWindow 'readonly' $RustExe -ReadOnly }
foreach ($path in @($tabs[0], $tabs[16], $tabs[17], $tabs[72], $tabs[-1])) {
    if (Invoke-ScaleGit @('-C',$path,'status','--porcelain')) { throw "Unexpected changes in $path" }
}
Write-Host "PASS $TabCount tabs, $CatalogCount catalog entries and $($groups.Count) groups on private Windows desktops"
