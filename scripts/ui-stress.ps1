#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(1, 100)] [int] $Cycles = 3,
    [ValidateRange(1, 2000)] [int] $Steps = 64,
    [ValidateRange(0, 500)] [int] $IntervalMs = 8,
    [ValidateRange(1, 100)] [int] $Notches = 3,
    [switch] $Profile
)

# One instrumented process checks list ranges. A separate process measures
# synchronous wheel-message round trips without range logging or screenshots.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'This stress test requires Windows.' }
if (!('RevGroveProbe' -as [type])) {
    Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs')
}

$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root ('.local\ui-stress\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $dir
Write-Host "Artifacts $dir"
$exe = Join-Path $dir 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$ranges = Join-Path $dir 'visible.tsv'

function Wait-Demo($Probe, [string] $Timing) {
    while ($Probe.Clock.ElapsedMilliseconds -lt 30000) {
        $Probe.Observe()
        if ($null -ne $Probe.WindowMs -and (Test-Path -LiteralPath $Timing)) {
            try { $log = [RevGroveProbe]::ReadShared($Timing) } catch [IO.IOException] { $log = '' }
            if ($log -match '\thistory-complete' -and $log -match '\tdiff-ready') {
                [Threading.Thread]::Sleep(500)
                return
            }
        }
        [Threading.Thread]::Sleep(25)
    }
    throw 'No ready demo window within 30 seconds. Check REVGROVE_TIMINGS in the artifact directory.'
}

function Get-ListTravel([string] $View) {
    $offsets = @(
        foreach ($line in [IO.File]::ReadLines($ranges)) {
            if ($line -match "^$View\t(\d+)\t(\d+)$" -and [int]$Matches[2] - [int]$Matches[1] -gt 1) {
                [int]$Matches[1] # Skip the single-item measurement callbacks.
            }
        }
    )
    if (!$offsets.Count) { throw "No $View ranges were reported." }
    $max = ($offsets | Measure-Object -Maximum).Maximum
    [pscustomobject]@{
        View = $View
        Start = $offsets[0]
        Furthest = $max
        End = $offsets[-1]
        DistinctStarts = @($offsets | Sort-Object -Unique).Count
        ChangedBothWays = ($max -gt $offsets[0] -and $max -gt $offsets[-1])
    }
}

function Get-RoundTrips([string] $View, [double[]] $Samples) {
    $sorted = @($Samples | Sort-Object)
    $n = $sorted.Count
    [pscustomobject]@{
        View = $View
        Messages = $n
        P50Ms = [math]::Round($sorted[[int][math]::Ceiling($n * 0.50) - 1], 3)
        P95Ms = [math]::Round($sorted[[int][math]::Ceiling($n * 0.95) - 1], 3)
        P99Ms = [math]::Round($sorted[[int][math]::Ceiling($n * 0.99) - 1], 3)
        MaxMs = [math]::Round($sorted[-1], 3)
        Over100Ms = @($sorted | Where-Object { $_ -gt 100 }).Count
    }
}

function Invoke-WheelPass([bool] $CheckTravel) {
    $label = if ($CheckTravel) { 'check' } else { 'measure' }
    $data = Join-Path $dir $label
    $null = New-Item -ItemType Directory -Path $data
    $timing = Join-Path $data 'startup.tsv'
    $info = [Diagnostics.ProcessStartInfo]::new($exe)
    $info.WorkingDirectory = $data
    $info.Environment['REVGROVE_DATA_DIR'] = $data
    $info.Environment['REVGROVE_TIMINGS'] = $timing
    $null = $info.Environment.Remove('REVGROVE_SCROLL_TRACE')
    if ($CheckTravel) { $info.Environment['REVGROVE_SCROLL_TRACE'] = $ranges }
    $null=$info.Environment.Remove('REVGROVE_UI_LAYOUT')
    $null=$info.Environment.Remove('REVGROVE_DIAGNOSTICS_DIR')
    if ($Profile -and !$CheckTravel) { $info.Environment['REVGROVE_DIAGNOSTICS_DIR']=$data }
    $stats=$null
    $passes = if ($CheckTravel) { 1 } else { $Cycles }
    $count = if ($CheckTravel) { 20 } else { $Steps }
    $pause = if ($CheckTravel) { 30 } else { $IntervalMs }
    $probe = [RevGroveProbe]::new()
    $records = [Collections.Generic.List[object]]::new()
    $memory = [Collections.Generic.List[object]]::new()
    try {
        $probe.Start($info, '--demo')
        Wait-Demo $probe $timing
        $probe.Observe()
        $before = [math]::Round($probe.Child.WorkingSet64 / 1MB, 2)
        $watch = [Diagnostics.Stopwatch]::StartNew()
        foreach ($cycle in 1..$passes) {
            foreach ($view in 'history', 'patch') {
                $point = $probe.WheelTarget($view -eq 'patch')
                foreach ($direction in -1, 1) {
                    for ($i = 0; $i -lt $count; $i++) {
                        $ms = $probe.Wheel($point, $direction * $Notches)
                        $records.Add([pscustomobject]@{
                            Cycle = $cycle
                            View = $view
                            Direction = $direction
                            Ms = $ms
                        })
                        if ($pause -gt 0) { [Threading.Thread]::Sleep($pause) }
                    }
                    # Let the async list update catch up before reversing.
                    [Threading.Thread]::Sleep(150)
                    $probe.Observe()
                    $memory.Add([pscustomobject]@{
                        Cycle = $cycle
                        View = $view
                        Direction = $direction
                        Ms = $watch.ElapsedMilliseconds
                        WorkingMiB = [math]::Round($probe.Child.WorkingSet64 / 1MB, 2)
                        PrivateMiB = [math]::Round($probe.Child.PrivateMemorySize64 / 1MB, 2)
                    })
                }
            }
        }
        $watch.Stop()
        [Threading.Thread]::Sleep(500)
        $probe.Observe()
        $after = [math]::Round($probe.Child.WorkingSet64 / 1MB, 2)
        $peak = [math]::Round($probe.Child.PeakWorkingSet64 / 1MB, 2)
        if ($Profile -and !$CheckTravel) {
            $flag=Join-Path $data 'snapshot.request'
            [IO.File]::WriteAllText($flag,'metrics')
            $deadline=$probe.Clock.ElapsedMilliseconds+10000
            while ((Test-Path -LiteralPath $flag) -and $probe.Clock.ElapsedMilliseconds -lt $deadline) {
                $probe.Observe()
                Start-Sleep -Milliseconds 50
            }
            if (Test-Path $flag) {throw 'GPUI profiler unavailable. Use the diagnostics build.'}
            $stats=Get-Content (Join-Path $data 'frame.json') -Raw | ConvertFrom-Json
            if ($stats.draw.count -le 1) {throw 'No frame samples'}
        }
    } finally {
        $probe.Dispose()
        $records | Export-Csv -LiteralPath (Join-Path $data 'wheel.csv') -NoTypeInformation
        $memory | Export-Csv -LiteralPath (Join-Path $data 'memory.csv') -NoTypeInformation
    }
    if ($probe.Forced) { throw "$label did not close normally." }
    if ($CheckTravel) {
        if (!(Test-Path -LiteralPath $ranges)) { throw 'REVGROVE_SCROLL_TRACE was not written.' }
        return @((Get-ListTravel 'history'), (Get-ListTravel 'patch'))
    }
    $roundTrips = foreach ($view in 'history', 'patch') {
        $samples = @($records | Where-Object View -EQ $view)
        Get-RoundTrips $view $samples.Ms
    }
    [pscustomobject]@{
        SHA256 = (Get-FileHash -LiteralPath $exe).Hash
        Cycles = $passes
        Steps = $count
        Notches = $Notches
        RequestedIntervalMs = $pause
        DurationMs = $watch.ElapsedMilliseconds
        BeforeWorkingMiB = $before
        AfterWorkingMiB = $after
        PeakWorkingMiB = $peak
        RoundTrips = $roundTrips
        FrameMetrics = $stats
    }
}

$travel = Invoke-WheelPass $true
$travel | Format-Table -AutoSize
if ($travel.ChangedBothWays -contains $false) {
    throw 'Both lists must move down and back up. Check visible.tsv.'
}
$measurement = Invoke-WheelPass $false
$result = [ordered]@{ VerifiedTravel = $travel; Measurement = $measurement }
$result | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
$measurement | Select-Object -Property * -ExcludeProperty RoundTrips | Format-List
$measurement.RoundTrips | Format-Table -AutoSize
