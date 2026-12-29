#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $ProbeFile = (Join-Path $PSScriptRoot 'WindowProbe.cs'),
    [switch] $Graph,
    [switch] $WideGraph,
    [switch] $Profile,
    [ValidateRange(10, 300)] [int] $TimeoutSeconds = 90
)

# Only an isolated fixture and a private Win32 desktop are used. One fast-import
# generates the deep history. All later application and test queries are reads.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($WideGraph) { $Graph=$true }
# Retain the ordinary 42-column sample. The opt-in 192-column variant
# exercises the compact graph's indexed lanes across the 20k boundary.
$extraBranches=if ($WideGraph) {190} else {40}
$expectedWidth=$extraBranches+2
if (!$IsWindows) { throw 'This test requires Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path $ProbeFile }
if (![RevGroveProbe].GetMethod('Click')) { throw 'The live-layout WindowProbe is required.' }
if ($WideGraph -and ![RevGroveProbe].GetMethod('HorizontalWheelAt')) {
    throw 'Start a new PowerShell session with the horizontal wheel WindowProbe.'
}
. "$PSScriptRoot\history-probe.ps1"
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root ('.local\history-smoke\' + [guid]::NewGuid().ToString('N'))
$repo = Join-Path $dir 'sample'
$data = Join-Path $dir 'data'
$homeDir = Join-Path $dir 'home'
$template = Join-Path $dir 'template'
$null = New-Item -ItemType Directory -Path $repo, $data, $homeDir, $template
Write-Host "Artifacts $dir"
$exe = Join-Path $dir 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
$config = Join-Path $dir 'empty.gitconfig'
$null = New-Item -ItemType File -Path $config
$layout = Join-Path $dir 'layout.json'
$states = Join-Path $dir 'history.jsonl'
$ranges = Join-Path $dir 'visible.tsv'
$relations = Join-Path $dir 'relations.jsonl'
$timing = Join-Path $dir 'timings.tsv'
$trace = Join-Path $dir 'app.trace.jsonl'
$report = [ordered]@{
    ExpectedWidth = $expectedWidth
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Git = $git
    GitVersion = (Get-Item -LiteralPath $git).VersionInfo.ProductVersion
    Passed = $false
    Controls = [Collections.Generic.List[string]]::new()
    Checks = [ordered]@{}
}
$cursor = @{ Lines = 0; Relations = 0 }
$probe = [RevGroveProbe]::new()

function New-HistoryProcess([string] $File) {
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

function Invoke-HistoryGit([string[]] $Arguments, [string] $Payload = '') {
    $info = New-HistoryProcess $git
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    $info.RedirectStandardError = $true
    $info.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
    $info.RedirectStandardInput = $Payload.Length -gt 0
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $output = $child.StandardOutput.ReadToEndAsync()
        $errors = $child.StandardError.ReadToEndAsync()
        if ($Payload.Length -gt 0) {
            $buffer = [Text.Encoding]::UTF8.GetBytes($Payload)
            $child.StandardInput.BaseStream.Write($buffer, 0, $buffer.Length)
            $child.StandardInput.Close()
        }
        $child.WaitForExit()
        if ($child.ExitCode) {
            throw "Fixture git $($Arguments[0]) failed ($($child.ExitCode)): $($errors.GetAwaiter().GetResult())"
        }
        return $output.GetAwaiter().GetResult().Trim()
    } finally { $child.Dispose() }
}

function Read-HistoryTimings([string] $Path = $timing) {
    # A slow UI step may produce many events before the next poll. Never
    # discard an earlier failure, or block a concurrent append to the log.
    if (!(Test-Path -LiteralPath $Path)) { return '' }
    $events = [RevGroveProbe]::ReadRecords($Path)
    $failure = $events -match '\terror '
    if ($failure) { throw "History query error $($failure[0]). See $Path" }
    return ($events -join [Environment]::NewLine)
}

function Add-CommitRecord(
    [int] $Mark, [string] $Branch, [int] $Parent, [int] $Time, [string] $Title,
    [string] $Path = '', [int] $Merge = 0
) {
    $author = if ($Mark -eq 4) { 'Rare Author' } else { 'Fixture' }
    $committer = if ($Mark -eq 5) { 'Rare Committer' } else { 'Fixture' }
    $date = 1700000000 + $Time
    $null = $stream.AppendLine("commit refs/heads/$Branch").AppendLine("mark :$Mark")
    $null = $stream.AppendLine("author $author <fixture@example.invalid> $date +0000")
    $null = $stream.AppendLine("committer $committer <fixture@example.invalid> $date +0000")
    $null = $stream.AppendLine("data $([Text.Encoding]::UTF8.GetByteCount($Title))").AppendLine($Title)
    if ($Parent) { $null = $stream.AppendLine("from :$Parent") }
    if ($Merge) { $null = $stream.AppendLine("merge :$Merge") }
    if ($Path) {
        $contents = if ($Graph -and $Mark -eq 2) { '--needle [x]' } else { 'content' }
        $null = $stream.AppendLine("M 100644 inline $Path").AppendLine("data $($contents.Length)").AppendLine($contents)
    }
    if ($Graph -and $Mark -eq 2) {
        $null=$stream.AppendLine('M 100644 inline folder2/adjacent.txt').AppendLine('data 6').AppendLine('nearby')
    }
    $null = $stream.AppendLine()
}

function Wait-HistoryState([string] $Event, [string] $Label, [switch]$Next) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        $null = Read-HistoryTimings
        if (Test-Path -LiteralPath $states) {
            try { $lines = [RevGroveProbe]::ReadRecords($states) } catch [IO.IOException] { $lines = @() }
            while ($cursor.Lines -lt $lines.Count) {
                $line = $lines[$cursor.Lines]
                if (!$line.EndsWith('}')) { break }
                $cursor.Lines++
                $state = $line | ConvertFrom-Json
                if ($state.event -ne $Event) {
                    if ($Next) {throw "Unexpected $($state.event) before $Event at $Label. See $states"}
                    continue
                }
                $report.Checks[$Label] = $state
                Write-Host "$Label loaded=$($state.rows) visible=$($state.visible) graph=$($state.graph) lanes=$($state.width)"
                [Threading.Thread]::Sleep(120)
                return $state
            }
        }
        [Threading.Thread]::Sleep(60)
    }
    throw "No $Event event for $Label. See $states"
}

function Find-HistoryControl([string] $Id, [switch] $Hidden) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        $null = Read-HistoryTimings
        if (Test-Path -LiteralPath $layout) {
            try { $bounds = ([RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable)[$Id] }
            catch [IO.IOException] { [Threading.Thread]::Sleep(60); continue }
            if ($Hidden -and $null -eq $bounds) { return }
            if (!$Hidden -and $null -ne $bounds -and $bounds.Count -eq 4 -and $bounds[2] -gt 4 -and $bounds[3] -gt 4) {
                return $bounds
            }
        }
        [Threading.Thread]::Sleep(60)
    }
    throw "Expected $Id hidden=$Hidden. See $layout"
}

function Wait-HistorySurface([string[]]$Present, [string[]]$Absent=@()) {
    # The layout probe reports painted rectangles even under an occluding
    # overlay. A neighbour lookup already has a Close button while loading,
    # before the first result row exists. Wait for the uncovered list.
    $covered=@('neighbour-close','neighbour-item-0','neighbour-item-1','graph-close',
        'revision-close','history-ref-search','history-ref-apply','history-options-close')
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $Present -Absent ($covered+$Absent)
    $null=Read-HistoryTimings
}

function Invoke-HistoryButton([string] $Id, [switch]$SingleResult) {
    if ($SingleResult) {
        # The graph and a single search result both have graph-relations.
        # Its horizontal position changes when the graph is no longer drawn.
        $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
        $stable=''
        $bounds=$null
        do {
            $probe.Observe()
            $before=$stable
            $stable=''
            try {
                $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
                if ($v.Contains('commit-0') -and !$v.Contains('commit-1') -and !$v.Contains('graph-row-0') -and
                    $v.Contains('history-clear') -and $v.Contains('history-locate') -and $v.Contains('graph-relations') -and
                    !$v.Contains('graph-close') -and !$v.Contains('全仓 ID') -and !$v.Contains('已加载')) {
                    $stable=($v['history-locate']+$v['graph-relations']+$v['commit-0']) -join ','
                    if ($before -ceq $stable -and $v[$Id][2] -gt 4 -and $v[$Id][3] -gt 4) {
                        $bounds=$v[$Id]
                        $report["single-$Id"]=$bounds
                        break
                    }
                }
            } catch [IO.IOException] {}
            [Threading.Thread]::Sleep(60)
        } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
        if (!$bounds) {throw "No stable single-result command $Id in $layout"}
    } else {
        $bounds = Find-HistoryControl $Id
    }
    $probe.Click($bounds[0], $bounds[1], $false)
    $report.Controls.Add($Id)
}

function Get-FilteredGraphButtons([Collections.IDictionary]$Frame,[int]$Columns) {
    # Scope changes keep the first commit but resize the graph column.
    # Use the same whole-lane geometry as Panel::graph_width. The probe
    # reports the centre and dimensions in logical pixels.
    $width=[Math]::Max(38,14*$Columns+10)
    if ($Frame['graph-close'] -or $Frame['history-ref-apply'] -or $Frame['history-options-close']) {return $null}
    $controls=[ordered]@{}
    foreach($name in 'commit-0','graph-row-0','history-scope','more','graph-relations') {
        $box=$Frame[$name]
        if (!$box -or $box.Count -ne 4 -or $box[2] -le 4 -or $box[3] -le 4) {return $null}
        $controls[$name]=$box
    }
    $lane=$controls['graph-row-0']
    $button=$controls['graph-relations']
    if ($lane[2] -ne $width -or [Math]::Abs($lane[1]-$controls['commit-0'][1]) -gt 1 -or
        $button[1] -ge $lane[1] -or $button[0] -le $lane[0]+$width/2) {return $null}
    return $controls
}
function Open-FilteredRelations($State,[string]$Label) {
    if ($State.rows -ne 20000 -or $State.graph -ne $State.rows -or !$State.columns -or
        $State.manual_lanes -or $State.selected -cne $first[0] -or $State.first -cne $first[0]) {
        throw "Unexpected graph or selection before $Label"
    }
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $prior=''
    do {
        $probe.Observe()
        $frame=$null
        try { $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable }
        catch [IO.IOException] {}
        $controls=if ($frame) { Get-FilteredGraphButtons $frame $State.columns }
        if ($controls) {
            $signature=$controls|ConvertTo-Json -Compress
            if ($prior -ceq $signature) {
                $b=$controls['graph-relations']
                $report["input-$Label"]=[ordered]@{Columns=$State.columns;Geometry=$controls;AtMs=$probe.Clock.Elapsed.TotalMilliseconds}
                $probe.Click($b[0],$b[1],$false)
                $report.Controls.Add('graph-relations')
                $panel=Wait-RelationState 'ready' $Label
                if ($panel.id -cne $State.selected){throw "Wrong relation centre for $Label"}
                return
            }
            $prior=$signature
        } else {$prior=''}
        [Threading.Thread]::Sleep(60)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "Expected $($State.columns) painted columns before $Label. See $layout"
}

function Get-UnpinGeometry([Collections.IDictionary]$Frame,[int]$Slot) {
    # Every pin change installs a new relation frame. B still exists on
    # both frames when clearing A, so its presence alone is insufficient.
    $ids=@('graph-close','graph-endpoint-0','graph-endpoint-1','graph-unpin-1')
    if ($Slot -eq 0) { $ids+='graph-unpin-0' }
    elseif ($Frame.Contains('graph-unpin-0')) {return $null}
    $rects=[ordered]@{}
    foreach ($id in $ids) {
        $v=$Frame[$id]
        if (!$v -or $v.Count -ne 4 -or $v[2] -le 4 -or $v[3] -le 4) {return $null}
        $rects[$id]=$v
    }
    return $rects
}

function Invoke-HistoryUnpin([ValidateRange(0,1)][int]$Slot) {
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $prior=''
    do {
        $probe.Observe()
        $view=$null
        try { $view=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable }
        catch [IO.IOException] {}
        $rects=if ($view) {Get-UnpinGeometry $view $Slot}
        if ($rects) {
            $signature=$rects|ConvertTo-Json -Compress
            if ($signature -ceq $prior) {
                $id="graph-unpin-$Slot"
                $b=$rects[$id]
                $report["unpin-input-$Slot"]=[ordered]@{Geometry=$rects;AtMs=$probe.Clock.Elapsed.TotalMilliseconds}
                $probe.Click($b[0],$b[1],$false)
                $report.Controls.Add($id)
                return
            }
            $prior=$signature
        } else {$prior=''}
        [Threading.Thread]::Sleep(60)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No current painted pin controls for slot $Slot in $layout"
}

function Wait-RelationState([string] $Event, [string] $Label) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        $null = Read-HistoryTimings
        if (Test-Path -LiteralPath $relations) {
            try { $lines = [RevGroveProbe]::ReadRecords($relations) } catch [IO.IOException] { $lines = @() }
            while ($cursor.Relations -lt $lines.Count) {
                $line = $lines[$cursor.Relations]
                if (!$line.EndsWith('}')) { break }
                $cursor.Relations++
                $state = $line | ConvertFrom-Json
                if ($state.failed) { throw "Failed to query relationships. See $relations" }
                if ($state.event -ne $Event) { throw "Unexpected relation event $($state.event) before $Label." }
                $report.Checks[$Label] = $state
                Write-Host "$Label id=$($state.id) event=$Event"
                [Threading.Thread]::Sleep(160)
                return $state
            }
        }
        [Threading.Thread]::Sleep(65)
    }
    throw "No $Event event for $Label. See $relations"
}

function Wait-ComparedPatch([int] $Ordinal) {
    # Each comparison must produce its own document, finished layout and
    # visible text. An earlier diff-ready alone says nothing about this pair.
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        $sections = (Read-HistoryTimings) -split '\tcompare-snapshots'
        if ($sections.Count -gt $Ordinal -and $sections[$Ordinal] -match '(?s)\tdiff-ready.*\tdiff-layout rows=[1-9]') {
            $painted = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
            if (@($painted.Keys -match '^diff-cell-\d+$').Count) { return }
        }
        [Threading.Thread]::Sleep(65)
    }
    throw "Comparison $Ordinal was not rendered. See $timing"
}

function Find-RestoredRefLabel([int] $GraphWidth) {
    # The model emits "complete" before GPUI paints the larger graph. The
    # one-lane and full-graph frames both expose graph-label-0, at different
    # x coordinates. Read graph and label bounds from the same layout file.
    $until=$probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        $null=Read-HistoryTimings
        try {$v=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable}
        catch [IO.IOException] { [Threading.Thread]::Sleep(60); continue }
        $lane=$v['graph-row-0']
        $label=$v['graph-label-0']
        if ($lane -and $label -and $lane[2] -eq $GraphWidth -and
            $label[2] -gt 4 -and $label[3] -gt 4 -and
            $label[0] -gt $lane[0]+$lane[2]/2 -and [math]::Abs($label[1]-$lane[1]) -le 1) {
            $report.RestoredBounds=[ordered]@{Graph=$lane;Label=$label}
            return $label
        }
        [Threading.Thread]::Sleep(60)
    }
    throw "Restored $GraphWidth DIP graph or reference label was not painted. See $layout"
}

function Get-MergeNodeFrame([Collections.IDictionary]$Frame,[int]$Columns) {
    $controls=Get-FilteredGraphButtons $Frame $Columns
    if (!$controls -or $Frame.Contains('graph-auto') -or $Frame.Contains('neighbour-close') -or
        $Frame.Contains('revision-close') -or $Frame.Contains('history-ref-search')) {return $null}
    $lane=$controls['graph-row-0']
    $grip=$Frame['graph-resize']
    $next=$Frame['graph-row-1']
    # The options row shifts the list by a whole row. Require the normal
    # header and two full rows in the same frame, aligned with the grip.
    if (!$grip -or $grip.Count -ne 4 -or $grip[2] -le 0 -or $grip[3] -le 4 -or
        !$next -or $next.Count -ne 4 -or $lane[3] -lt 16 -or
        $next[0] -ne $lane[0] -or $next[2] -ne $lane[2] -or $next[3] -ne $lane[3] -or
        [Math]::Abs($next[1]-$lane[1]-$lane[3]) -gt 1 -or
        [Math]::Abs($grip[0]-$lane[0]-$lane[2]/2) -gt 7 -or
        [Math]::Abs($grip[1]-$controls['graph-relations'][1]) -gt 2) {return $null}
    $controls['graph-resize']=$grip
    $controls['graph-row-1']=$next
    return $controls
}

function Invoke-MergeNode($State) {
    if ($State.column -ne 0 -or $State.selected -cne $first[0] -or $State.first -cne $first[0]) {
        throw 'The top-left node is not the selected merge.'
    }
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $prior=''
    do {
        $probe.Observe()
        $null=Read-HistoryTimings
        $frame=$null
        try {$frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable}
        catch [IO.IOException] {}
        $controls=if ($frame) {Get-MergeNodeFrame $frame $State.columns}
        if ($controls) {
            $signature=($controls.Values|ForEach-Object {$_ -join ','}) -join '|'
            if ($prior -ceq $signature) {
                $lane=$controls['graph-row-0']
                $x=[int]($lane[0]-$lane[2]/2)+11
                $report.MergeNode=[ordered]@{
                    Columns=$State.columns; Geometry=$controls; Point=@($x,$lane[1])
                    AtMs=$probe.Clock.Elapsed.TotalMilliseconds
                }
                $probe.Click($x,$lane[1],$false)
                return
            }
            $prior=$signature
        } else {$prior=''}
        [Threading.Thread]::Sleep(60)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No uncovered merge node at $($State.columns) columns. See $layout"
}

function Wait-HistoryWheelView([int]$After,[bool]$Away) {
    # The layout file only changes when painted rectangles change. Require
    # a fresh list render as well, skipping GPUI's one-item measurement.
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $prior=''
    do {
        $probe.Observe()
        $null=Read-HistoryTimings
        $previous=$prior
        $prior=''
        try {
            $lines=[RevGroveProbe]::ReadRecords($ranges)
            for ($i=$lines.Length-1; $i -ge $After; $i--) {
                if ($lines[$i] -cnotmatch '^history\t(\d+)\t(\d+)$') {continue}
                $start=[int]$Matches[1]
                $end=[int]$Matches[2]
                if ($end-$start -lt 3) {continue}
                if (($start -gt 0) -ne $Away) {break}
                $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
                # The first row can be partially clipped. Its successor is
                # fully painted and exposes even a sub-row vertical drift.
                $row=$frame["commit-$($start+1)"]
                $lane=$frame["graph-row-$($start+1)"]
                $left=$frame['graph-left']
                $right=$frame['graph-right']
                if (!$row -or !$lane -or !$left -or !$right -or !$frame['more'] -or
                    $frame.Contains('commit-0') -eq $Away -or $frame.Contains('graph-close') -or
                    $frame.Contains('history-options-close') -or $frame.Contains('history-ref-apply') -or
                    $lane[2] -ne 14*$initial.columns+10 -or $lane[3] -lt 16 -or
                    [Math]::Abs($lane[1]-$row[1]) -gt 1 -or $lane[1] -le $left[1] -or
                    $left[0] -ge $right[0] -or [Math]::Abs($left[1]-$right[1]) -gt 1) {break}
                $view=[ordered]@{
                    First=$start; End=$end; Row=$lane
                    Header=@([int](($left[0]+$right[0])/2),$left[1])
                }
                $prior=$view | ConvertTo-Json -Compress
                if ($prior -ceq $previous) {return $view}
                break
            }
        } catch [IO.IOException] {}
        [Threading.Thread]::Sleep(60)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "Missing fresh, stable history viewport after record $After (away from top=$Away). See $ranges"
}

function Test-HistoryWheelRouting {
    $chars=[long][RevGroveProbe]::HorizontalWheelCharacters()
    $limit=[long]($initial.width-$initial.columns)
    if (!$chars -or $limit -le 0 -or $initial.column -ne 0) {
        throw "Need enabled horizontal wheel scrolling and a wide graph at column zero. Chars=$chars limit=$limit"
    }
    $view=Wait-HistoryWheelView 0 $false
    $original=$view
    $column=0L
    $report.Wheel=[ordered]@{Characters=$chars;Initial=$view}
    # Keep the target away from the top during both horizontal directions
    # so clamping cannot hide X being applied to the vertical list too.
    foreach ($step in @(
        @{Name='header-right';Target='Header';Units=120;Parts=1},
        @{Name='list-down';Vertical=-8},
        @{Name='row-left';Target='Row';Units=-120;Parts=1},
        @{Name='row-split';Target='Row';Units=15;Parts=8},
        @{Name='list-up';Vertical=12},
        @{Name='header-left';Target='Header';Units=-120;Parts=1}
    )) {
        $name=$step.Name
        if ([RevGroveProbe]::ReadRecords($states).Length -ne $cursor.Lines) {
            throw "Unconsumed history state before $name"
        }
        $after=[RevGroveProbe]::ReadRecords($ranges).Length
        if ($step.ContainsKey('Vertical')) {
            $null=$probe.WheelAt($view.Row[0],$view.Row[1],$step.Vertical)
            $next=Wait-HistoryWheelView $after ($step.Vertical -lt 0)
            if ($view.First -eq $next.First -or [RevGroveProbe]::ReadRecords($states).Length -ne $cursor.Lines) {
                throw "Vertical input failed to move only the list at $name"
            }
            $report.Wheel[$name]=$next
        } else {
            $point=$view[$step.Target]
            $origin=$column
            $crossings=[Collections.Generic.List[int]]::new()
            # SendMessageTimeout returns after the handler appends its
            # acknowledgement. Never retry a notch or sleep inside a burst.
            for ($n=1; $n -le $step.Parts; $n++) {
                $null=$probe.HorizontalWheelAt($point[0],$point[1],$step.Units)
                $expected=$origin+[long][Math]::Truncate($n*$step.Units*$chars/120.0)
                $expected=[Math]::Clamp($expected,0L,$limit)
                $events=[RevGroveProbe]::ReadRecords($states)
                $received=$events.Length-$cursor.Lines
                if ($received -ne [int]($expected -ne $column)) {
                    throw "At $name message $n, expected column $column to $expected but received $received events. See $states"
                }
                if ($expected -eq $column) {continue}
                $ack=$events[$cursor.Lines] | ConvertFrom-Json
                if ($ack.event -cne 'graph-scroll' -or $ack.column -ne $expected -or
                    $ack.columns -ne $initial.columns -or $ack.width -ne $initial.width -or
                    $ack.selected -cne $initial.selected -or $ack.base -cne $initial.base -or
                    $ack.visible -ne $initial.visible -or ($ack.travel -join ',') -cne ($initial.travel -join ',')) {
                    throw "Expected graph-scroll to column $expected with unchanged selection at $name message $n"
                }
                $cursor.Lines++
                $column=$ack.column
                $crossings.Add($column)
            }
            if (!$crossings.Count) {throw "No horizontal movement at $name"}
            $next=Wait-HistoryWheelView $after ($view.First -gt 0)
            if ($view.First -ne $next.First -or $view.End -ne $next.End -or
                ($view.Row -join ',') -cne ($next.Row -join ',') -or
                [RevGroveProbe]::ReadRecords($states).Length -ne $cursor.Lines) {
                throw "Horizontal input changed vertical position or caused extra history events at $name"
            }
            $report.Checks["wheel-$name"]=$ack
            $report.Wheel[$name]=[ordered]@{Units=$step.Units;Count=$step.Parts;Columns=$crossings;View=$next}
        }
        $view=$next
    }
    if ($column -ne 0 -or $view.First -ne 0 -or ($view.Row -join ',') -cne ($original.Row -join ',')) {
        throw 'Wheel routing failed to restore the initial graph and list position.'
    }
}

function Test-GraphControls {
    $primary = $first[1]
    $head = $first[0]
    $topic = Invoke-HistoryGit @('rev-parse','refs/heads/topic')
    $grip = Find-HistoryControl 'graph-resize'
    $x = [int]$grip[0]
    $y = [int]$grip[1]
    $probe.Pointer(0x200, $x, $y, 0)
    $probe.Pointer(0x201, $x, $y, 1)
    $probe.Pointer(0x200, ($x-42), $y, 1)
    $probe.Pointer(0x202, ($x-42), $y, 0)
    $width = Wait-HistoryState 'graph-width' 'manual-width'
    if ($width.columns -ne $initial.columns - 3 -or $width.manual_lanes -ne $width.columns) { throw 'Dragging must snap to whole lanes.' }
    Invoke-HistoryButton 'history-columns'
    Invoke-HistoryButton 'graph-auto'
    $auto = Wait-HistoryState 'graph-width' 'auto-width'
    if ($auto.columns -ne $initial.columns -or $auto.manual_lanes) { throw 'Automatic width did not restore.' }
    Invoke-HistoryButton 'history-options-close'
    Invoke-MergeNode $auto
    $null = Wait-HistoryState 'graph-node' 'merge-node'
    $rootState = Wait-RelationState 'ready' 'merge-relations'
    if ($rootState.id -ne $head -or $rootState.parents.Count -ne 2 -or
        $rootState.parents[0] -ne $primary -or $rootState.parents[1] -ne $topic -or
        $rootState.refs -lt 3 -or $rootState.pair[0] -ne $primary -or $rootState.pair[1] -ne $head) {
        throw 'Incorrect merge order, defaults or references.'
    }
    Invoke-HistoryButton 'graph-parent-a-1'
    $pinned = Wait-RelationState 'pin' 'pin-secondary-parent'
    if (!$pinned.pinned[0] -or $pinned.pair[0] -ne $topic) { throw 'Second parent was not pinned.' }
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'graph-parent-b-1','graph-unpin-0' -Absent 'graph-unpin-1'
    Invoke-HistoryButton 'graph-parent-b-1'
    $same = Wait-RelationState 'pin' 'equal-endpoints'
    if ($same.pair[0] -ne $topic -or $same.pair[1] -ne $topic) { throw 'Expected identical endpoints.' }
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'graph-unpin-0','graph-unpin-1','graph-swap','graph-compare'
    Invoke-HistoryButton 'graph-swap'
    Invoke-HistoryButton 'graph-compare'
    $probe.Key(0x0D) # Enter must also reject equal endpoints.
    $probe.Key(0x74) # F5 must refresh this panel without losing the pins.
    $same = Wait-RelationState 'ready' 'refresh-equal-endpoints'
    if ($same.id -ne $head -or $same.pair[0] -ne $topic -or $same.pair[1] -ne $topic) {
        throw 'Comparing or refreshing equal endpoints changed the selection.'
    }
    Invoke-HistoryButton 'graph-focus-b-0'
    $pinned = Wait-RelationState 'pin' 'pin-merge'
    if (!$pinned.pinned[1] -or $pinned.pair[1] -ne $head) { throw 'Merge was not pinned.' }
    Invoke-HistoryButton 'graph-swap'
    $swapped = Wait-RelationState 'swap' 'reverse-pair'
    if ($swapped.pair[0] -ne $head -or $swapped.pair[1] -ne $topic) { throw 'Incorrect comparison order.' }
    Invoke-HistoryButton 'graph-parent-open-1'
    $child = Wait-RelationState 'ready' 'topic-relations'
    if ($child.id -ne $topic -or $child.children.Count -ne 1 -or $child.children[0] -ne $head -or
        $child.back -ne 1 -or $child.pair[0] -ne $head -or $child.pair[1] -ne $topic) {
        throw 'Direct child, back stack or active pair changed unexpectedly.'
    }
    Invoke-HistoryButton 'graph-back'
    if ((Wait-RelationState 'ready' 'back-merge').id -ne $head) { throw 'Back lost the merge.' }
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'graph-compare','graph-parent-open-1' -Absent 'graph-back','graph-child-open-0'
    Invoke-HistoryButton 'graph-compare'
    $null = Wait-RelationState 'compare' 'start-comparison'
    $compared = Wait-HistoryState 'graph-compare' 'comparison-target'
    if ($compared.compared[0] -ne $head -or $compared.compared[1] -ne $topic -or
        $compared.selected -ne $topic -or $compared.base -ne $head) {
        throw 'The actual diff is not the reversed pair.'
    }
    Wait-ComparedPatch 1
    Wait-HistorySurface -Present 'graph-relations','leave-compare','viewer-bases'
    Invoke-HistoryButton 'graph-relations'
    $reopened = Wait-RelationState 'ready' 'reopened-pins'
    if (!$reopened.pinned[0] -or !$reopened.pinned[1]) { throw 'Closing lost comparison pins.' }
    Invoke-HistoryButton 'graph-child-jump-0'
    if ((Wait-HistoryState 'graph-jump' 'jump-child').selected -ne $head) { throw 'Incorrect child selection.' }
    Wait-HistorySurface -Present 'graph-row-0','commit-0','details' -Absent 'leave-compare'
    $row = Find-HistoryControl 'graph-row-0'
    $beforeEdge = [RevGroveProbe]::ReadRecords($states).Count
    $probe.Click(([int]($row[0] - $row[2] / 2) + 25), ([int]($row[1] + $row[3] / 2) - 2), $false)
    if ((Wait-HistoryState 'graph-line' 'click-merge-line').selected -ne $topic) { throw 'Incorrect edge target.' }
    Invoke-HistoryButton 'graph-relations'
    $atTopic = Wait-RelationState 'ready' 'topic-for-branch'
    if ($atTopic.id -cne $topic) {throw "The edge landed on $topic but the relationship inspector opened $($atTopic.id)."}
    $edgeVisits=@([RevGroveProbe]::ReadRecords($states) | Select-Object -Skip $beforeEdge |
        ConvertFrom-Json | Where-Object event -eq 'visit')
    if ($edgeVisits.Count -ne 1 -or $edgeVisits[0].selected -cne $topic) {throw 'A single edge click must select exactly its destination.'}
    Invoke-HistoryButton 'graph-ref-0'
    $walk = Wait-HistoryState 'complete' 'anchored-topic'
    if ($walk.tip -ne $topic -or $walk.first -ne $topic -or $walk.selected -ne $topic) { throw 'Branch anchor failed.' }
    Wait-HistorySurface -Present 'history-scope','graph-row-0','commit-0'
    Invoke-HistoryButton 'history-scope'
    $restored = Wait-HistoryState 'complete' 'restored-all'
    if ($restored.first -ne $head -or $restored.width -ne $initial.width -or
        $restored.columns -ne $auto.columns -or $restored.tip) { throw 'Graph scope was not restored.' }
    $label = Find-RestoredRefLabel $row[2]
    $probe.Click($label[0],$label[1],$false)
    $report.Controls.Add('graph-label-0')
    if ((Wait-RelationState 'ready' 'click-refs').id -ne $head) { throw 'Ref label opened another commit.' }
    $mark=Get-HistoryDetailMark
    Invoke-HistoryButton 'graph-focus-jump-0'
    if ((Wait-HistoryState 'graph-jump' 'jump-merge').selected -ne $head) { throw 'Failed to restore HEAD.' }
    Wait-HistoryDetailFrame $mark 'jump-merge' $head
}

function Wait-HistoryTreeTarget([int] $Start, [string] $Expected) {
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $null=Read-HistoryTimings
        $records=[RevGroveProbe]::ReadRecords($trace)
        for (; $Start -lt $records.Count; $Start++) {
            $line=$records[$Start]
            if (!$line.Contains('"event":"start"') -or !$line.Contains('"ls-tree"')) { continue }
            $command=$line | ConvertFrom-Json
            if ($command.argv -cnotcontains 'ls-tree') { continue }
            # Never let a later correct lookup mask a stale first click.
            $target=$command.argv[-2]
            if ($command.argv[-1] -cne '--' -or $target -cne $Expected) {
                throw "First ls-tree expected $Expected, got $target. See $trace"
            }
            return $target
        }
        [Threading.Thread]::Sleep(60)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $until)
    throw "No new ls-tree for $Expected. See $trace"
}

function Get-HistoryDetailMark {
    return @{Trace=[RevGroveProbe]::ReadRecords($trace).Count;Timings=[RevGroveProbe]::ReadRecords($timing).Count}
}

function Read-HistoryCommands([int]$Start, [string]$Verb) {
    $records=[RevGroveProbe]::ReadRecords($trace)
    for ($i=$Start; $i -lt $records.Count; $i++) {
        if (!$records[$i].Contains('"event":"start"') -or !$records[$i].Contains('"'+$Verb+'"')) {continue}
        $entry=$records[$i]|ConvertFrom-Json
        if ($entry.argv -ccontains $Verb) { $entry }
    }
}

function Wait-HistoryDetailPaint($Mark, [string]$Label) {
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $null=Read-HistoryTimings
        $events=([RevGroveProbe]::ReadRecords($timing) | Select-Object -Skip $Mark.Timings) -join "`n"
        if ($events -match '(?s)\tdiff-ready.*\tdiff-layout rows=[1-9]') {break}
        if ($probe.Clock.Elapsed.TotalSeconds -ge $until) {throw "No fresh detail rendering for $Label"}
        [Threading.Thread]::Sleep(60)
    } while ($true)
}

function Wait-HistoryDetailFrame($Mark, [string]$Label, [string]$Expected) {
    # Both fixture commits change topic.txt. Seeing that file, or the fixed
    # navigation buttons alone, cannot distinguish their two detail views.
    $state=$report.Checks[$Label]
    $row=[array]::IndexOf($all,$Expected)
    if ($state.selected -cne $Expected -or $state.compared -or $state.base -or
        $row -lt 0 -or $row -ge $state.visible -or $state.graph -ne $state.visible) {
        throw "Wrong selected commit or graph for $Label"
    }
    Wait-HistoryDetailPaint $Mark $Label
    $calls=@(Read-HistoryCommands $Mark.Trace 'diff-tree')
    if ($calls.Count -ne 2 -or $calls[0].argv -cnotcontains '--name-status' -or
        $calls[0].argv[-2] -cne $Expected -or $calls[0].argv[-1] -cne '--' -or
        $calls[1].argv -cnotcontains '--patch' -or $calls[1].argv[-3] -cne $Expected -or
        $calls[1].argv[-2] -cne '--' -or $calls[1].argv[-1] -cne 'topic.txt') {
        throw "Expected a single file list and patch for $Expected at $Label. See $trace"
    }
    Wait-HistorySurface -Present "commit-$row","graph-row-$row",'history-child','history-parent','details','file-0','diff-first-change' -Absent 'leave-compare','history-locate','history-clear'
    $report["detail-$Label"]=[ordered]@{Selected=$Expected;VisibleRow=$row;Reads=$calls.Count;AtMs=$probe.Clock.Elapsed.TotalMilliseconds}
}

function Open-HistoryParentChooser([string[]]$Parents, [string]$Label) {
    # One gesture per request. A later correct answer cannot hide a first
    # lookup of the wrong commit or a duplicate button activation.
    $start=[RevGroveProbe]::ReadRecords($trace).Count
    Invoke-HistoryButton 'history-parent'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present 'neighbour-close','neighbour-item-0','neighbour-item-1' -Absent 'neighbour-item-2','graph-close','revision-close'
    $calls=@(Read-HistoryCommands $start 'log')
    if ($Parents.Count -ne 3 -or $calls.Count -ne 2 -or
        $calls[0].argv -cnotcontains '--no-walk=unsorted' -or $calls[0].argv[-3] -cnotlike '--format=*' -or
        $calls[0].argv[-2] -cne $Parents[0] -or $calls[0].argv[-1] -cne '--' -or
        $calls[1].argv -cnotcontains '--no-walk=unsorted' -or $calls[1].argv[-4] -cnotlike '--format=*' -or
        $calls[1].argv[-3] -cne $Parents[1] -or $calls[1].argv[-2] -cne $Parents[2] -or
        $calls[1].argv[-1] -cne '--') {throw "Wrong source or parent order at $Label. See $trace"}
    $report["chooser-$Label"]=[ordered]@{Source=$Parents[0];Parents=$Parents[1..2];Reads=$calls.Count;AtMs=$probe.Clock.Elapsed.TotalMilliseconds}
}

function Assert-HistoryChildRead([int]$Start,[string]$Source,[string]$Child) {
    # Both parents can lead to the same merge. Check the starting commit too.
    $calls=@(Read-HistoryCommands $Start 'log')
    if ($calls.Count -ne 3 -or
        $calls[0].argv -cnotcontains '--no-walk=unsorted' -or $calls[0].argv[-2] -cne $Source -or
        $calls[1].argv -cnotcontains '--ancestry-path' -or $calls[1].argv -cnotcontains "^$Source" -or
        $calls[2].argv -cnotcontains '--no-walk=unsorted' -or $calls[2].argv[-2] -cne $Child) {
        throw "Expected exactly one direct-child lookup from $Source to $Child. See $trace"
    }
    $report.ChildLookup=[ordered]@{Source=$Source;Child=$Child;Reads=$calls.Count}
}

function Test-HistoryNavigation {
    $head=$first[0]
    # These controls share the Alt+Up/Down handlers without injecting
    # modifier state into the user's interactive desktop.
    $parents=(Invoke-HistoryGit @('rev-list','-1','--parents',$head)).Split(' ')
    Open-HistoryParentChooser $parents 'first'
    $mark=Get-HistoryDetailMark
    $probe.Key(0x28)
    $probe.Key(0x0D)
    $chosen=Wait-HistoryState 'graph-jump' 'parent-chooser'
    if ($chosen.selected -ne $parents[2]) {throw 'Parent selection followed a display row instead of the second parent.'}
    Wait-HistoryDetailFrame $mark 'parent-chooser' $parents[2]
    $mark=Get-HistoryDetailMark
    Invoke-HistoryButton 'history-child'
    $child=Wait-HistoryState 'graph-jump' 'unique-child'
    if ($child.selected -ne $head) {throw 'Unique direct child did not return to HEAD.'}
    Wait-HistoryDetailFrame $mark 'unique-child' $head
    Assert-HistoryChildRead $mark.Trace $parents[2] $head
    $beforeChooser=$cursor.Lines
    Open-HistoryParentChooser $parents 'reopened'
    $probe.Key(0x1B)
    Wait-HistorySurface -Present 'history-parent','history-child','commit-0','commit-1','graph-row-0','details','file-0'
    Invoke-HistoryButton 'commit-1'
    $picked=Wait-HistoryState 'visit' 'navigation-second'
    $extra=@([RevGroveProbe]::ReadRecords($states) | Select-Object -Skip $beforeChooser | ConvertFrom-Json |
        Where-Object { $_.event -in 'graph-jump','jump' })
    if ($extra.Count) {throw 'Closing the second parent chooser caused an unexpected jump'}
    if ($picked.selected -ne $all[1]) { throw 'Wrong commit chosen for navigation.' }
    Invoke-HistoryButton 'history-back'
    if ((Wait-HistoryState 'recalled' 'navigation-back').selected -ne $head) { throw 'Back lost the merge.' }
    Invoke-HistoryButton 'history-forward'
    if ((Wait-HistoryState 'recalled' 'navigation-forward').selected -ne $all[1]) { throw 'Forward did not restore the selected commit.' }
    $row=Find-HistoryControl 'commit-1'
    $probe.Pointer(0x20b,$row[0],$row[1],0x10000)
    $probe.Pointer(0x20c,$row[0],$row[1],0x10000)
    if ((Wait-HistoryState 'recalled' 'navigation-mouse').selected -ne $head) {throw 'Mouse Back did not restore HEAD.'}
    Invoke-HistoryButton 'commit-2'
    $different=Wait-HistoryState 'visit' 'navigation-new-target'
    if ($different.selected -ne $all[2] -or $different.travel[1]) { throw 'A new visit retained stale forward history.' }
    Invoke-HistoryButton 'history-back'
    $null=Wait-HistoryState 'recalled' 'navigation-merge'

    Invoke-HistoryButton 'history-search-mode'
    Invoke-HistoryButton '全仓 ID'
    Find-HistoryControl '全仓 ID' -Hidden
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds $all[1] -IdTrace $trace
    $result=Wait-HistoryState 'complete' 'nearby-search'
    if ($result.visible -ne 1 -or $result.selected -ne $all[1]) {throw 'The ID fixture was not isolated.'}
    Invoke-HistoryButton 'history-locate' -SingleResult
    $context=Wait-HistoryState 'complete' 'nearby-context'
    if ($context.tip -or $context.first -ne $head -or $context.selected -ne $all[1] -or $context.graph -ne 20000) {
        throw 'Locating a nearby search result lost the rest of the graph.'
    }
    Invoke-HistoryButton 'history-back'
    $query=Wait-HistoryState 'recalled' 'nearby-query'
    if ($query.visible -ne 1 -or $query.selected -ne $all[1] -or $query.graph -ne 0) {throw 'Back lost the sparse result.'}
    # Observe both paints. The sidebar button exists in both frames, but
    # the sparse frame still points at the search result, not the merge.
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present 'history-back','history-clear','history-locate','commit-0' -Absent 'commit-1'
    Invoke-HistoryButton 'history-back'
    $origin=Wait-HistoryState 'recalled' 'nearby-origin'
    if ($origin.selected -ne $head -or $origin.graph -ne 20000) {throw 'Back lost the original graph.'}
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
        -Present 'open-revision','more','graph-row-0','graph-row-1','commit-0','commit-1' `
        -Absent 'history-clear','history-locate'

    $start=[RevGroveProbe]::ReadRecords($trace).Count
    Invoke-HistoryButton 'open-revision'
    $report.RevisionTree=Wait-HistoryTreeTarget $start "$($head)^{commit}"
    $start=[RevGroveProbe]::ReadRecords($trace).Count
    Invoke-HistoryButton 'revision-entry-0'
    $report.RevisionFolder=Wait-HistoryTreeTarget $start "$($head)^{commit}:folder"
    Invoke-HistoryButton 'revision-directory-history'
    $folder=Wait-HistoryState 'complete' 'directory-history'
    if ($folder.tip -ne $head -or $folder.graph -ne 0 -or $folder.rows -ne 1 -or
        $folder.selected -ne $first[-2] -or $folder.first_parent) { throw 'Directory history did not use the pinned commit.' }
    $limited=Wait-HistoryState 'directory-files' 'directory-limited'
    if ($limited.detail_files -ne 1 -or $limited.directory_all) {throw 'The similarly named folder2 leaked into folder.'}
    Wait-HistorySurface -Present 'history-directory-all','history-locate','file-0'
    Invoke-HistoryButton 'history-directory-all'
    $unfiltered=Wait-HistoryState 'directory-files' 'directory-all'
    if ($unfiltered.detail_files -ne 2 -or !$unfiltered.directory_all) {throw 'Full changes were not restored.'}
    Invoke-HistoryButton 'history-directory-only'
    $focused=Wait-HistoryState 'directory-files' 'directory-focus'
    if ($focused.detail_files -ne 1 -or $focused.directory_all) {throw 'Reapplied directory filter changed the result.'}
    Invoke-HistoryButton 'history-locate'
    $walk=Wait-HistoryState 'complete' 'directory-graph'
    if ($walk.tip -ne $first[-2] -or $walk.graph -ne 2 -or $walk.selected -ne $first[-2]) { throw 'Could not navigate from a deep path result into the graph.' }
    Invoke-HistoryButton 'history-back'
    $back=Wait-HistoryState 'recalled' 'directory-back'
    if ($back.tip -ne $head -or $back.rows -ne 1 -or $back.graph -ne 0 -or $back.selected -ne $first[-2]) { throw 'The pinned search was not restored.' }
    Invoke-HistoryButton 'history-forward'
    $forward=Wait-HistoryState 'recalled' 'directory-forward'
    if ($forward.graph -ne 2 -or $forward.selected -ne $first[-2]) { throw 'Forward did not return to the anchored graph.' }
    Invoke-HistoryButton 'history-back'
    $null=Wait-HistoryState 'recalled' 'directory-search-again'
    Invoke-HistoryButton 'history-back'
    $full=Wait-HistoryState 'recalled' 'directory-restored'
    if ($full.tip -or $full.graph -ne 20000 -or $full.selected -ne $head -or $full.width -ne $expectedWidth) { throw 'Directory browsing did not return to the full graph.' }
}

function Test-HistoryRefScopes {
    # The history filter uses the same stable full-name order as for-each-ref.
    $names=(Invoke-HistoryGit @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/tags')) -split '\r?\n'
    $i=[array]::IndexOf($names,'refs/heads/wide-1')
    $j=[array]::IndexOf($names,'refs/heads/wide-10')
    $tag=[array]::IndexOf($names,'refs/tags/demo-a')
    $tips=(Invoke-HistoryGit @('rev-list','--date-order',$names[$i],$names[$j])) -split '\r?\n'
    Invoke-HistoryButton 'history-ref-picker'
    Invoke-HistoryButton "history-ref-$i"
    Invoke-HistoryButton "history-ref-$j"
    Invoke-HistoryButton 'history-ref-apply'
    $inc=Wait-HistoryState 'complete' 'included-pair'
    if ($inc.rows -ne 3 -or $inc.first -ne $tips[0] -or $inc.last -ne $tips[-1] -or
        $inc.pending -or $inc.reference_filter[0] -or $inc.reference_filter[1] -ne 2) {
        throw 'The two included tips must share their root exactly once.'
    }
    Wait-HistorySurface -Present 'history-ref-picker','commit-0','graph-row-0' -Absent 'more'
    Invoke-HistoryButton 'history-ref-picker'
    Invoke-HistoryButton 'history-ref-exclude'
    Invoke-HistoryButton 'history-ref-apply'
    $exc=Wait-HistoryState 'complete' 'excluded-pair'
    $expected=@($all | Where-Object { $_ -ne $tips[0] -and $_ -ne $tips[1] })
    if (!$exc.reference_filter[0] -or $exc.reference_filter[1] -ne 2 -or $exc.width -ne ($expectedWidth-2) -or
        $exc.first -ne $first[0] -or $exc.next -ne $expected[20000]) {throw 'Exclusion removed unrelated ancestors.'}
    Wait-HistorySurface -Present 'history-ref-picker','commit-0','graph-row-0','more'
    Invoke-HistoryButton 'history-ref-picker'
    Invoke-HistoryButton 'history-ref-matches'
    Invoke-HistoryButton 'history-ref-apply'
    $none=Wait-HistoryState 'complete' 'exclude-all'
    if ($none.rows -or $none.graph -or $none.selected -or $none.reference_filter[1] -ne $names.Count) {
        throw 'An empty reference set must never silently default to HEAD.'
    }
    Wait-HistorySurface -Present 'history-scope','history-ref-picker' -Absent 'commit-0','more','graph-row-0'
    Invoke-HistoryButton 'history-scope'
    $null=Wait-HistoryState 'complete' 'clear-exclusions'
    Invoke-HistoryButton 'history-ref-picker'
    $null=Find-HistoryControl 'history-ref-search'
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'history-ref-search' -Focused 'history-ref-search'
    $probe.Text('REFS/TAGS/DEMO')
    $null=Find-HistoryControl "history-ref-$tag"
    Invoke-HistoryButton 'history-ref-matches'
    Invoke-HistoryButton 'history-ref-apply'
    $tags=Wait-HistoryState 'complete' 'tag-filter'
    if ($tags.reference_filter[0] -or $tags.reference_filter[1] -ne 2 -or $tags.width -ne 2 -or
        $tags.first -ne $first[0] -or $tags.rows -ne 20000) {throw 'Matching tags were not deduplicated by OID.'}
    Wait-HistorySurface -Present 'history-back','graph-row-0','more'
    Invoke-HistoryButton 'history-back'
    $back=Wait-HistoryState 'recalled' 'ref-filter-back'
    if ($back.reference_filter -or $back.width -ne $expectedWidth -or $back.selected -ne $first[0]) {throw 'Back lost the all-refs graph.'}
    Invoke-HistoryButton 'history-forward'
    $forward=Wait-HistoryState 'recalled' 'ref-filter-forward'
    if ($forward.reference_filter[1] -ne 2 -or $forward.width -ne 2) {throw 'Forward lost the tag filter.'}
    Invoke-HistoryButton 'history-scope'
    $cleared=Wait-HistoryState 'complete' 'clear-tag-filter'
    if ($cleared.reference_filter -or $cleared.width -ne $expectedWidth) {throw 'Tag filter did not clear.'}
    Open-FilteredRelations $cleared 'include-from-panel'
    Invoke-HistoryButton 'graph-ref-include-0'
    $one=Wait-HistoryState 'complete' 'include-current-tip'
    if ($one.reference_filter[0] -or $one.reference_filter[1] -ne 1 -or $one.width -ne 2) {
        throw 'A single include from the relation panel should follow main.'
    }
    Open-FilteredRelations $one 'exclude-from-panel'
    Invoke-HistoryButton 'graph-ref-exclude-0'
    $neg=Wait-HistoryState 'complete' 'exclude-current-tip'
    if (!$neg.reference_filter[0] -or $neg.reference_filter[1] -ne 1 -or $neg.width -ne $expectedWidth -or $neg.first -ne $first[0]) {
        throw 'Excluding main must retain the same tip through its two tags.'
    }
    Wait-HistorySurface -Present 'history-scope','graph-row-0','more'
    Invoke-HistoryButton 'history-scope'
    $null=Wait-HistoryState 'complete' 'reset-panel-filter'
}

function Invoke-HistorySelectionInput([string]$Label,[string]$Control) {
    # The ordinary cursor stays at HEAD while the marked set changes.
    # A range toggle keeps the same count. Its next row click consumes the
    # current range flag, and the following marked event proves the span.
    $state=$report.Checks[$Label]
    if ($state.first -cne $all[0] -or $state.selected -cne $all[0] -or $state.reference_filter -or
        $state.width -ne $expectedWidth -or $state.manual_lanes -or !$state.columns -or $state.column -ne 0 -or
        $state.rows -notin 20000,$all.Count -or [bool]$state.next -ne ($state.rows -eq 20000) -or
        $state.graph -ne $state.rows -or $state.visible -ne $state.rows) {
        throw "Unexpected cursor or graph before $Control at $Label"
    }
    $with=@('commit-0','graph-row-0','history-scope','details','file-0','diff-first-change')
    $without=@('neighbour-close','graph-close','revision-close','history-ref-search','history-ref-apply',
        'history-options-close','history-clear','history-locate','leave-compare','base-close','commit-rail',
        'plan-cancel','dismiss-palette','show-commit-files','diff-loading','diff-read-failed')
    $pair='compare-endpoint-a','compare-endpoint-b','viewer-bases','swap'
    if ($state.compared) {$with+=$pair} else {$without+=$pair}
    $markBar='history-mark-range','history-mark-all','history-mark-compare','history-mark-done'
    $ordinary='history-select','history-top','graph-left','graph-right','graph-relations'
    if ($null -eq $state.marked) {
        $with+=$ordinary
        $without+=$markBar
        if ($state.next) {$with+='more'} else {$without+='more'}
    } else {
        $with+=$markBar+"history-mark-count-$($state.marked)"
        $without+=$ordinary+'more'+'text-input-ready'
    }
    if ($Control -ne 'Escape' -and $Control -notin $with) {$with+=$Control}
    $rowKey=if ($Control -cmatch '^commit-(\d+)$') {"graph-row-$($Matches[1])"}
    if ($rowKey) {$with+=$rowKey}
    $width=[math]::Max(38,14*$state.columns+10)
    # The preceding exclusion and all-refs views can have the same graph
    # width. Compare the scope button with this run's measured all-refs size.
    $scopeWidth=$report['input-include-from-panel'].Geometry['history-scope'][2]
    $measure={
        param($frame)
        if (@($frame.Keys -cmatch '^history-mark-count-\d+$').Count -ne [int]($null -ne $state.marked)) {return}
        foreach ($key in $without) {if ($frame.Contains($key)) {return}}
        $boxes=[ordered]@{}
        foreach ($key in $with) {
            $b=$frame[$key]
            if (!$b -or $b.Count -ne 4 -or $b[2] -le 4 -or $b[3] -le 4) {return}
            $boxes[$key]=$b
        }
        $lane=$boxes['graph-row-0']
        if ($lane[2] -ne $width -or $boxes['history-scope'][2] -ne $scopeWidth -or
            [Math]::Abs($lane[1]-$boxes['commit-0'][1]) -gt 1) {return}
        if ($rowKey) {
            $row=$boxes[$Control]
            $graph=$boxes[$rowKey]
            if ($graph[2] -ne $width -or [Math]::Abs($row[1]-$graph[1]) -gt 1 -or
                $row[0] -le $graph[0]+$width/2) {return}
        }
        return $boxes
    }
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $previous=''
    do {
        $probe.Observe()
        $null=Read-HistoryTimings
        $boxes=$null
        try { $boxes=& $measure ([RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable) }
        catch [IO.IOException] {}
        $signature=if ($boxes) {$boxes|ConvertTo-Json -Compress} else {''}
        if ($signature -and $signature -ceq $previous) {break}
        if ($probe.Clock.Elapsed.TotalSeconds -ge $until) {throw "No stable $Control for $Label. See $layout"}
        $previous=$signature
        [Threading.Thread]::Sleep(60)
    } while ($true)
    if ([RevGroveProbe]::ReadRecords($states).Count -ne $cursor.Lines) {
        throw "Unexpected history event before $Control at $Label. See $states"
    }
    $report["selection-$Label-$Control"]=[ordered]@{Columns=$state.columns;Marked=$state.marked;AtMs=$probe.Clock.Elapsed.TotalMilliseconds}
    # Never retransmit an input while waiting for the app's acknowledgement.
    if ($Control -eq 'Escape') {
        $probe.Key(0x1B)
    } else {
        $point=$boxes[$Control]
        $probe.Click($point[0],$point[1],$false)
        $report.Controls.Add($Control)
    }
}

function Test-HistorySelection {
    Invoke-HistorySelectionInput 'reset-panel-filter' 'history-select'
    if ((Wait-HistoryState 'marked' 'mark-head' -Next).marked -ne 1) {throw 'Expected the focused commit as the range start.'}
    Invoke-HistorySelectionInput 'mark-head' 'history-mark-range'
    Invoke-HistorySelectionInput 'mark-head' 'commit-3'
    if ((Wait-HistoryState 'marked' 'mark-span' -Next).marked -ne 4) {throw 'The range must include both endpoints.'}
    Invoke-HistorySelectionInput 'mark-span' 'commit-1'
    if ((Wait-HistoryState 'marked' 'mark-toggle' -Next).marked -ne 3) {throw 'Toggling one row changed the rest of the set.'}
    $comparison=Get-HistoryDetailMark
    Invoke-HistorySelectionInput 'mark-toggle' 'history-mark-compare'
    $state=Wait-HistoryState 'marked-compare' 'mark-compare' -Next
    if ($state.compared[0] -ne $all[3] -or $state.compared[1] -ne $all[0] -or
        $state.base -ne $all[3] -or $state.selected -ne $all[0] -or $null -ne $state.marked) {
        throw 'Selected endpoints were compared out of displayed order.'
    }
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    while ($true) {
        $probe.Observe()
        $actual=@([RevGroveProbe]::ReadRecords($trace) | Select-Object -Skip $comparison.Trace |
            Where-Object { $_ -match '"event":"start"' -and $_.Contains($all[3]) } |
            ForEach-Object { $_ | ConvertFrom-Json } | Where-Object {
                $_.argv -contains 'diff' -and $_.argv -contains '--patch' -and
                ($_.argv -join ' ').Contains("$($all[3]) $($all[0]) -- ")
            })
        if ($actual.Count) {break}
        if ($probe.Clock.Elapsed.TotalSeconds -gt $until) {throw 'No Git patch for selected endpoints.'}
        [Threading.Thread]::Sleep(80)
    }
    Wait-HistoryDetailPaint $comparison 'mark-compare'
    $start=$report.Checks['mark-head'].travel
    if ($state.travel[0] -ne ($start[0]+1) -or $state.travel[1]) {throw 'Unexpected history while starting the marked comparison.'}
    $backMark=Get-HistoryDetailMark
    Invoke-HistorySelectionInput 'mark-compare' 'history-back'
    $restored=Wait-HistoryState 'recalled' 'mark-back' -Next
    if ($restored.selected -ne $all[0] -or $restored.compared -or $restored.base) {throw 'Back retained a stale comparison.'}
    if ($restored.travel[0] -ne $start[0] -or $restored.travel[1] -ne 1) {throw 'Back did not undo exactly one comparison.'}
    Wait-HistoryDetailFrame $backMark 'mark-back' $all[0]
    Invoke-HistorySelectionInput 'mark-back' 'history-select'
    if ((Wait-HistoryState 'marked' 'mark-before-all' -Next).marked -ne 1) {throw 'Back did not restore the original range anchor.'}
    Invoke-HistorySelectionInput 'mark-before-all' 'history-mark-all'
    if ((Wait-HistoryState 'marked' 'mark-visible' -Next).marked -ne 20000) {throw 'Select all must use the loaded page.'}
    Invoke-HistorySelectionInput 'mark-visible' 'Escape'
    if ($null -ne (Wait-HistoryState 'marked' 'mark-escape' -Next).marked) {throw 'Escape did not close multi-selection.'}
    Wait-HistorySurface -Present 'history-select','graph-right' -Absent 'history-mark-done'
}

function Test-FilteredComparison {
    # Neither endpoint is visible after switching to a single root result.
    $pair = $report.Checks['comparison-target'].compared
    $rootId = $first[-1]
    Invoke-HistoryButton 'history-search-mode'
    Invoke-HistoryButton '全仓 ID'
    Find-HistoryControl '全仓 ID' -Hidden
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds $rootId -IdTrace $trace
    $filtered = Wait-HistoryState 'complete' 'only-root'
    if ($filtered.visible -ne 1 -or $filtered.selected -ne $rootId -or $filtered.graph -ne 0) {
        throw 'Expected an isolated root result.'
    }
    Invoke-HistoryButton 'graph-relations' -SingleResult
    $rootState = Wait-RelationState 'ready' 'root-with-pins'
    if ($rootState.id -ne $rootId -or $rootState.parents.Count -or $rootState.children.Count -ne ($extraBranches+1) -or
        $rootState.pair[0] -ne $pair[0] -or $rootState.pair[1] -ne $pair[1]) {
        throw 'Paging or filtering changed pinned IDs or direct children.'
    }
    Invoke-HistoryButton 'graph-endpoint-1'
    if ((Wait-RelationState 'ready' 'open-hidden-endpoint').id -ne $pair[1]) { throw 'Incorrect B target.' }
    $probe.Key(0x08) # Backspace
    if ((Wait-RelationState 'ready' 'back-to-root').id -ne $rootId) { throw 'Failed to return to the root.' }
    $probe.Key(0x0D) # Enter
    $null = Wait-RelationState 'compare' 'enter-comparison'
    $compared = Wait-HistoryState 'graph-compare' 'hidden-comparison-target'
    if ($compared.selected -or $compared.base -or $compared.visible -ne 1 -or
        $compared.compared[0] -ne $pair[0] -or $compared.compared[1] -ne $pair[1]) {
        throw 'A hidden endpoint must stay bound by full ID, without selecting another row.'
    }
    Wait-ComparedPatch 2
    Wait-HistorySurface -Present 'graph-relations','leave-compare','viewer-bases'
    Invoke-HistoryButton 'graph-relations'
    $opened = Wait-RelationState 'ready' 'reopen-hidden-b'
    if ($opened.id -cne $pair[1] -or !$opened.pinned[0] -or !$opened.pinned[1] -or
        $opened.pair[0] -cne $pair[0] -or $opened.pair[1] -cne $pair[1] -or !$opened.parents.Count) {
        throw 'Lost hidden B or its pinned comparison.'
    }
    foreach ($slot in 0,1) {
        Invoke-HistoryUnpin $slot
        $reset = Wait-RelationState 'pin' "unset-slot-$slot"
        if ($reset.id -cne $opened.id -or $reset.pinned[0] -or $reset.pinned[1] -ne ($slot -eq 0) -or
            $reset.pair[0] -cne $opened.parents[0] -or $reset.pair[1] -cne $opened.id) {
            throw 'Comparison slot did not clear on the correct endpoint.'
        }
    }
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present 'graph-close','graph-endpoint-0','graph-endpoint-1' -Absent 'graph-unpin-0','graph-unpin-1'
    $probe.Key(0x1B) # Esc
    Find-HistoryControl 'graph-close' -Hidden
    Invoke-HistoryButton 'leave-compare'
    $target = Wait-HistoryState 'complete' 'leave-hidden-snapshot'
    if ($target.selected -ne $pair[1] -or $target.compared) {
        throw 'Leaving the comparison selected the sole unrelated result instead of B.'
    }
    Invoke-HistoryButton 'history-back'
    $back = Wait-HistoryState 'recalled' 'restore-hidden-snapshot'
    if ($back.visible -ne 1 -or $back.selected -or $back.base -or
        $back.compared[0] -ne $pair[0] -or $back.compared[1] -ne $pair[1]) {
        throw 'Back failed to restore hidden IDs, the query or the comparison.'
    }
    Invoke-HistoryButton 'history-clear'
    $restored = Wait-HistoryState 'complete' 'restored-paged-history'
    if ($restored.selected -ne $first[0] -or $restored.rows -ne 20000 -or !$restored.first_parent) {
        throw 'Clearing a filtered comparison did not restore the requested first-parent history.'
    }
}

function Test-HistoryHints {
    foreach ($label in '路径','作者') {
        Invoke-HistoryButton 'history-search-mode'
        Invoke-HistoryButton $label
        Find-HistoryControl $label -Hidden
        Send-SgHistoryQuery $probe $layout $TimeoutSeconds $(if($label -eq '路径'){'old ['}else{'Fixture'})
        $null=Wait-HistoryState 'complete' "hint-input-$label"
        Invoke-HistoryButton 'history-hint-0'
        $hit=Wait-HistoryState 'complete' "hint-picked-$label"
        if ($label -eq '路径' -and ($hit.visible -ne 1 -or $hit.selected -ne $first[-2])) {
            throw 'Path hint did not use the literal repository-relative path.'
        }
        if ($label -eq '作者' -and $hit.visible -ne 20000) {throw 'Author hint did not select the full identity.'}
        Invoke-HistoryButton 'history-clear'
        $null=Wait-HistoryState 'complete' "hint-clear-$label"
    }
}

function Test-HistoryTerm([string] $Label, [string] $Term, [string] $Expected) {
    Invoke-HistoryButton 'history-search-mode'
    Invoke-HistoryButton $Label
    Find-HistoryControl $Label -Hidden
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds $Term
    if ($Label -eq '改动行正则') {
        $null=Find-HistoryControl 'history-regex-run'
        Find-HistoryControl 'commit-0' -Hidden
        $probe.Key(0x0d)
    }
    $state = Wait-HistoryState 'complete' $Label
    if ($state.visible -ne 1 -or $state.selected -ne $Expected -or $state.graph -ne 0) {
        throw "Incorrect result for $Label"
    }
    if ($Label -eq '改动行正则') {
        if (!$state.first_parent -or !$state.current -or !$state.topo) {throw 'Expression lost the selected history scope'}
        Invoke-HistoryButton 'history-locate'
        $found=Wait-HistoryState 'complete' 'regex-off-page'
        if ($found.selected -cne $Expected -or $found.tip -cne $Expected -or $found.graph -ne 2) {
            throw 'A deep regex match was not located at its real graph anchor'
        }
        Invoke-HistoryButton 'history-back'
        $back=Wait-HistoryState 'recalled' 'regex-recalled'
        if ($back.selected -cne $Expected -or $back.visible -ne 1 -or $back.graph -or !$back.first_parent -or !$back.current) {
            throw 'Back lost the regex results or scope'
        }
        $walks=@([RevGroveProbe]::ReadRecords($trace)|Where-Object { $_.Contains('"event":"start"') -and $_.Contains('-G') } |
            ForEach-Object {$_|ConvertFrom-Json}|Where-Object {$_.argv -ccontains 'log' -and $_.argv -ccontains "-G$Term"})
        if ($walks.Count -ne 2) {throw 'Expected one exact -G argument on submission and again when revisiting the successful search'}
        foreach ($walk in $walks) {
            if ($walk.argv -notcontains '--no-ext-diff' -or $walk.argv -notcontains '--no-textconv' -or
                $walk.argv -notcontains '--first-parent' -or $walk.argv -notcontains '--topo-order' -or
                @($walk.argv -clike '-G*').Count -ne 1) {throw 'Incorrect regular expression command'}
        }
        $report.RegexQueries=$walks.Count
    }
    Invoke-HistoryButton 'history-clear'
    $restored = Wait-HistoryState 'complete' "$Label-reset"
    if ($restored.rows -ne 20000 -or $restored.graph -ne 20000) { throw "Failed to clear $Label" }
}

function Invoke-HistoryProfile {
    # The measured child has no layout, history, wheel-range or Git tracing.
    # Its GPUI histograms include initial render; they do not measure the GPU.
    $metrics = Join-Path $dir 'profile'
    $null = New-Item -ItemType Directory -Path $metrics
    $log = Join-Path $metrics 'startup.tsv'
    $launch = New-HistoryProcess $exe
    $launch.Environment['REVGROVE_DATA_DIR'] = $metrics
    $launch.Environment['REVGROVE_TIMINGS'] = $log
    $launch.Environment['REVGROVE_DIAGNOSTICS_DIR'] = $metrics
    $session = [RevGroveProbe]::new()
    # Keep chronological samples in memory. No file I/O in the timed loop.
    $samples = [Collections.Generic.List[object]]::new()
    try {
        $session.Start($launch, $repo)
        $ready = $false
        while ($session.Clock.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
            $session.Observe()
            $events = Read-HistoryTimings $log
            if ($events -match '\thistory-complete' -and $events -match '\tdiff-ready') {
                $ready = $true
                break
            }
            [Threading.Thread]::Sleep(75)
        }
        if (!$ready) { throw "History profile not ready. See $log" }
        [Threading.Thread]::Sleep(500)
        $target = $session.WheelTarget($false)
        $roundTrips = [Collections.Generic.List[double]]::new()
        foreach ($step in -3,3,-3,3) {
            foreach ($n in 1..96) {
                $sent = $session.Clock.ElapsedMilliseconds
                try {
                    $ms = $session.Wheel($target, $step)
                } catch {
                    $elapsed = $session.Clock.ElapsedMilliseconds - $sent
                    $exception = $_.Exception.GetBaseException()
                    $code = if ($exception -is [ComponentModel.Win32Exception]) { $exception.NativeErrorCode } else { $exception.HResult }
                    $flag = Join-Path $metrics 'snapshot.request'
                    [IO.File]::WriteAllText($flag, 'metrics')
                    $exit = if ($session.Child.WaitForExit(1500)) { $session.Child.ExitCode } else { 'running' }
                    $active = !(Test-Path -LiteralPath $flag)
                    $report.ProfileFailure = [ordered]@{
                        Completed = $roundTrips.Count; Elapsed = $elapsed; Child = $exit; ErrorCode = $code; Snapshot = $active
                        SentMs = $sent; Notches = $step; TimeoutMs = 1000
                    }
                    throw "Profile failed after $($roundTrips.Count) messages in $elapsed ms, child $exit, code $code, snapshot $active. $($exception.Message)"
                }
                $roundTrips.Add($ms)
                $samples.Add([pscustomobject]@{SentMs=$sent; Notches=$step; RoundTripMs=$ms})
                [Threading.Thread]::Sleep(12)
            }
            [Threading.Thread]::Sleep(200)
        }
        $flag = Join-Path $metrics 'snapshot.request'
        [IO.File]::WriteAllText($flag, 'metrics')
        $deadline = $session.Clock.Elapsed.TotalSeconds + 12
        while (Test-Path -LiteralPath $flag) {
            if ($session.Clock.Elapsed.TotalSeconds -gt $deadline) { throw 'Use a diagnostics build for -Profile.' }
            $session.Observe()
            [Threading.Thread]::Sleep(50)
        }
        $frame = Get-Content -LiteralPath (Join-Path $metrics 'frame.json') -Raw | ConvertFrom-Json
        if ($frame.draw.count -lt 32) { throw 'Too few rendered frames.' }
        if ($roundTrips.Count -ne 384) { throw 'Incomplete wheel sample.' }
        $roundTrips.Sort()
        $session.Child.Refresh()
        $report.Profile = [ordered]@{
            Messages = $roundTrips.Count
            MessageP95Ms = $roundTrips[[int][math]::Ceiling($roundTrips.Count * 0.95) - 1]
            MessageMaxMs = $roundTrips[-1]
            PeakWorkingMiB = [math]::Round($session.Child.PeakWorkingSet64 / 1MB, 2)
            PrivateMiB = [math]::Round($session.Child.PrivateMemorySize64 / 1MB, 2)
            Frame = $frame
        }
        Write-Host ("Graph profile frames={0} draw p50={1:N3}ms p95={2:N3}ms" -f $frame.draw.count, $frame.draw.p50_ms, $frame.draw.p95_ms)
    } finally {
        try {
            if ($null -ne $session.Child -and $session.RequestClose()) {
                $null = $session.Child.WaitForExit(5000)
                if ($session.Child.HasExited) { $report.ProfileExit = $session.Child.ExitCode }
            }
        } finally { $session.Dispose() }
        $report.ProfileForced = $session.Forced
        $samples | Export-Csv -LiteralPath (Join-Path $metrics 'wheel.csv')
    }
    $null = Read-HistoryTimings $log
    if ($session.Forced) { throw 'Profile process failed to close cleanly.' }
    if ($report['ProfileExit'] -ne 0) { throw 'Profile process did not return success.' }
}

function Test-HistoryTravel {
    $null = Find-HistoryControl 'commit-0'
    $point = $probe.WheelTarget($false)
    foreach ($i in 1..20) {
        $null = $probe.Wheel($point, -3)
        [Threading.Thread]::Sleep(30)
    }
    [Threading.Thread]::Sleep(350)
    $current = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
    $starts = @($current.Keys | ForEach-Object { if ($_ -match '^commit-(\d+)$') { [int]$Matches[1] } })
    if (!$starts.Count -or ($starts | Measure-Object -Minimum).Minimum -le 0) { throw 'History did not scroll.' }
    $report.Profile.CheckedTravel = ($starts | Measure-Object -Minimum).Minimum
    foreach ($i in 1..24) {
        $null = $probe.Wheel($point, 3)
        [Threading.Thread]::Sleep(30)
    }
    $null = Find-HistoryControl 'commit-0'
}

try {
    $null = Invoke-HistoryGit @('init', '--quiet', '-b', 'main', '.')
    $actual = Invoke-HistoryGit @('rev-parse', '--show-toplevel')
    if ([IO.Path]::GetFullPath($actual) -ne $repo) { throw 'Unexpected sample repository.' }
    $stream = [Text.StringBuilder]::new()
    $count = 20010
    for ($i = 1; $i -le $count; $i++) {
        $path = if ($i -eq 1) { 'seed.txt' } elseif ($i -eq 2) { 'folder/-old [x].txt' } else { '' }
        if ($Graph -and $i -eq $count) { $path = 'main-only.txt' }
        $message = if ($i -eq 3) { 'message' + [char]10 + [char]10 + 'body-only [needle]' } else { "sample $i" }
        Add-CommitRecord $i 'main' ($i - 1) $i $message $path
    }
    Add-CommitRecord ($count + 1) 'topic' ($count - 1) ($count + 1) 'topic change' 'topic.txt'
    Add-CommitRecord ($count + 2) 'main' $count ($count + 500) 'merge tip' 'topic.txt' ($count + 1)
    for ($i = 1; $i -le $extraBranches; $i++) {
        Add-CommitRecord ($count + 2 + $i) "wide-$i" 1 ($count + 2 + $i) "other $i"
    }
    $null = $stream.AppendLine('done')
    $inputText = $stream.ToString().Replace([Environment]::NewLine, [string][char]10)
    $null = Invoke-HistoryGit @('fast-import', '--quiet', '--done') $inputText
    $null = Invoke-HistoryGit @('read-tree', '-mu', 'HEAD')
    if ($Graph) {
        $null = Invoke-HistoryGit @('tag', 'demo-a')
        $null = Invoke-HistoryGit @('tag', 'demo-b')
        $beforeRefs = Invoke-HistoryGit @('show-ref')
        $beforeIndex = (Get-FileHash -LiteralPath (Join-Path $repo '.git/index')).Hash
    }
    $all = (Invoke-HistoryGit @('rev-list', '--date-order', '--branches', 'HEAD')) -split '\r?\n'
    $branch = [int](Invoke-HistoryGit @('rev-list', '--count', 'HEAD'))
    $first = (Invoke-HistoryGit @('rev-list', '--first-parent', 'HEAD')) -split '\r?\n'
    if ($all.Count -ne $count + $expectedWidth -or $branch -ne $count + 2 -or $first.Count -ne $count + 1) {
        throw 'Incorrect generated history.'
    }

    if ($Profile) { Invoke-HistoryProfile }
    $info = New-HistoryProcess $exe
    $info.Environment['REVGROVE_DATA_DIR'] = $data
    $info.Environment['REVGROVE_TIMINGS'] = $timing
    $info.Environment['REVGROVE_HISTORY_TRACE'] = $states
    if ($WideGraph) { $info.Environment['REVGROVE_SCROLL_TRACE'] = $ranges }
    if ($Graph) { $info.Environment['REVGROVE_RELATIONS_TRACE'] = $relations }
    $info.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $info.Environment['GIT_TRACE2_EVENT'] = $trace.Replace('\', '/')
    $probe.Start($info, $repo)
    $null = $probe.Child.Handle
    $initial = Wait-HistoryState 'complete' 'all'
    if ($initial.rows -ne 20000 -or $initial.next -ne $all[20000] -or $initial.selected -ne $first[0] -or
        $initial.graph -ne 20000 -or $initial.pending -eq 0 -or $initial.width -ne $expectedWidth) {
        throw 'Incorrect first page, selection or pending graph.'
    }
    if ($Profile) { Test-HistoryTravel }
    if ($WideGraph) { Test-HistoryWheelRouting }
    if ($Graph) { Test-GraphControls; Test-HistoryNavigation; Test-HistoryRefScopes; Test-HistorySelection }
    Invoke-HistoryButton 'graph-right'
    if ((Wait-HistoryState 'pan' 'right').column -le 0) { throw 'No horizontal movement' }
    Invoke-HistoryButton 'graph-left'
    if ((Wait-HistoryState 'pan' 'left').column -ne 0) { throw 'Failed to pan back' }
    Invoke-HistoryButton 'highlight'
    Invoke-HistoryButton '所选祖先'
    $null = Wait-HistoryState 'highlight' 'selected'
    if ($Graph) {Wait-HistorySurface -Present 'more','graph-right','history-select','commit-0' -Absent '所选祖先'}
    Invoke-HistoryButton 'more'
    $page = Wait-HistoryState 'appended' 'all-appended'
    if ($page.rows -ne $all.Count -or $page.graph -ne $all.Count -or $page.last -ne $all[-1] -or
        $page.pending -ne 0 -or $page.next -or $page.selected -ne $initial.selected -or $page.highlighted -ne $branch) {
        throw 'All-branch continuation lost an edge, selection or highlight.'
    }
    if ($Graph) {
        Invoke-HistorySelectionInput 'all-appended' 'history-select'
        if ((Wait-HistoryState 'marked' 'marked-after-append' -Next).marked -ne 1) {throw 'Appending changed the range anchor.'}
        Invoke-HistorySelectionInput 'marked-after-append' 'history-mark-all'
        $many=Wait-HistoryState 'marked' 'highlight-all-marked' -Next
        if ($many.marked -ne $all.Count -or $many.highlighted -ne $all.Count) {throw 'Selection missed the loaded tail.'}
        Invoke-HistorySelectionInput 'highlight-all-marked' 'history-columns'
        Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) `
            -Present 'history-options-close','作者','引用' -Absent 'history-mark-done',"history-mark-count-$($all.Count)",'history-select','graph-close'
        Invoke-HistoryButton 'history-options-close'
        Wait-HistorySurface -Present 'history-select','graph-right','graph-row-0','commit-0' -Absent 'history-mark-done',"history-mark-count-$($all.Count)",'more'
        Invoke-HistoryButton 'graph-right'
        $reset=Wait-HistoryState 'pan' 'single-highlight' -Next
        if ($null -ne $reset.marked -or $reset.highlighted -ne $branch) {throw 'Leaving selection retained unrelated ancestry.'}
        Invoke-HistoryButton 'graph-left'
        $null=Wait-HistoryState 'pan' 'single-highlight-reset'
    }

    Invoke-HistoryButton 'history-scope'
    $null = Wait-HistoryState 'complete' 'current'
    Invoke-HistoryButton 'more'
    $page = Wait-HistoryState 'appended' 'current-appended'
    if (!$page.current -or $page.rows -ne $branch -or $page.highlighted -ne $branch) { throw 'Wrong HEAD history.' }
    Invoke-HistoryButton 'first-parent'
    $null = Wait-HistoryState 'complete' 'first'
    Invoke-HistoryButton 'more'
    $page = Wait-HistoryState 'appended' 'first-appended'
    if (!$page.first_parent -or $page.rows -ne $first.Count -or $page.width -ne 1 -or $page.pending -ne 0) {
        throw 'Wrong first-parent history.'
    }
    Invoke-HistoryButton 'topo'
    if (!(Wait-HistoryState 'complete' 'topo').topo) { throw 'Ordering did not change.' }
    if ($Graph) { Test-FilteredComparison }
    if ($Graph) { Test-HistoryHints }

    Test-HistoryTerm '路径' 'folder/-old [x].txt' $first[-2]
    Test-HistoryTerm '提交消息' 'BODY-ONLY [needle]' $first[-3]
    Test-HistoryTerm '消息多词' '[needle] MESSAGE' $first[-3]
    Test-HistoryTerm '作者' 'rare author' $first[-4]
    Test-HistoryTerm '提交者' 'rare committer' $first[-5]
    if ($Graph) {
        Test-HistoryTerm '全仓 ID' $first[-5].Substring(0,12).ToUpperInvariant() $first[-5]
        Test-HistoryTerm '变更内容' '--needle [x]' $first[-2]
        Test-HistoryTerm '改动行' '--needle [x]' $first[-2]
        Test-HistoryTerm '改动行正则' '^--nee(dle|dles) \[x\]$' $first[-2]
    }
    Invoke-HistoryButton 'history-search-mode'
    Invoke-HistoryButton '已加载'
    Find-HistoryControl '已加载' -Hidden
    Send-SgHistoryQuery $probe $layout $TimeoutSeconds 'merge tip'
    $quick = Wait-HistoryState 'filtered' 'quick'
    if ($quick.visible -ne 1 -or $quick.selected -ne $first[0]) { throw 'Local filter lost HEAD.' }
    if ($Graph) {
        Invoke-HistoryButton 'history-locate'
        $located = Wait-HistoryState 'locate' 'quick-located'
        if ($located.visible -ne 20000 -or $located.selected -ne $first[0]) {throw 'Quick locate lost HEAD.'}
        Invoke-HistoryButton 'history-back'
        $returned=Wait-HistoryState 'recalled' 'quick-recalled'
        if ($returned.visible -ne 1 -or $returned.selected -ne $first[0]) {throw 'Quick filter was not restored.'}
    }
    Invoke-HistoryButton 'history-columns'
    Invoke-HistoryButton '作者'
    Invoke-HistoryButton 'history-options-close'
    $settings = Get-Content -LiteralPath (Join-Path $data 'session.json') -Raw | ConvertFrom-Json
    if (!$settings.history_columns.hide_author) { throw 'Column preference was not persisted.' }

    $commands = @([RevGroveProbe]::ReadRecords($trace) | Where-Object { $_ -match '"event":"start"' } |
        ForEach-Object { $_ | ConvertFrom-Json })
    $queries = @($commands | Where-Object { $_.argv -contains 'log' })
    $report.SkipQueries = @($queries | Where-Object { $_.argv -contains '--skip=20000' }).Count
    if ($report.SkipQueries -ne 3) { throw 'Continuation must query only subsequent pages.' }
    if ($Graph) {
        $patches = @($commands | Where-Object { $_.argv -contains 'diff' -and $_.argv -contains 'main-only.txt' })
        $pair = $report.Checks['comparison-target'].compared
        $report.ComparedPatches = @($patches | Where-Object {
            $_.argv -contains '--patch' -and ($_.argv -join ' ').Contains("$($pair[0]) $($pair[1]) -- main-only.txt")
        }).Count
        if ($report.ComparedPatches -lt 2) {
            throw 'Expected Git patches for both visible and hidden endpoints and main-only.txt.'
        }
        if ((Invoke-HistoryGit @('symbolic-ref','HEAD')) -ne 'refs/heads/main' -or
            (Invoke-HistoryGit @('show-ref')) -ne $beforeRefs -or
            (Get-FileHash -LiteralPath (Join-Path $repo '.git/index')).Hash -ne $beforeIndex) {
            throw 'Read-only graph controls changed HEAD, references or the index.'
        }
    }
    if ((Invoke-HistoryGit @('status', '--porcelain=v1')) -or
        (Invoke-HistoryGit @('rev-parse','HEAD')) -ne $first[0]) { throw 'Fixture was changed.' }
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
    } finally { $probe.Dispose() }
    $report.Forced = $probe.Forced
    if ($probe.Forced -or $report['ExitCode'] -ne 0) { $report.Passed = $false }
    if ($report.Passed) {
        try { $null = Read-HistoryTimings }
        catch { $report.Passed = $false; $report.Failure = $_.Exception.Message }
    }
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
}
if ($report['Failure']) { throw $report.Failure }
if (!$report.Passed) { throw 'History process failed to close cleanly.' }
Write-Host "PASS $($report.Checks.Count) history checks, $($report.SkipQueries) Git continuations"
