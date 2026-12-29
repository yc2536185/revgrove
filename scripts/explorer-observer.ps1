#Requires -Version 7.2
# Dot-source from the Windows Explorer smoke test. The caller supplies a unique
# existing fixture root before triggering the action. No window activation,
# navigation, synthetic input, title scraping or process-wide shutdown.
if (!('SgExplorerNative' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class SgExplorerNative {
    private delegate bool Visit(IntPtr window, IntPtr data);
    [DllImport("user32.dll")] private static extern bool EnumWindows(Visit visit, IntPtr data);
    [DllImport("user32.dll")] private static extern bool EnumChildWindows(IntPtr parent, Visit visit, IntPtr data);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetClassName(IntPtr window, StringBuilder name, int size);
    [DllImport("user32.dll")] private static extern IntPtr GetAncestor(IntPtr window, uint flags);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);

    private static string ClassOf(IntPtr window) {
        var name = new StringBuilder(128);
        GetClassName(window, name, name.Capacity);
        return name.ToString();
    }
    public static long Frame(long window) {
        return GetAncestor((IntPtr)window, 2 /* GA_ROOT */).ToInt64();
    }
    public static long[] Tabs(long frame) {
        var tabs = new List<long>();
        // Include hidden tabs. A single ShellWindows entry need not imply a single tab.
        EnumChildWindows((IntPtr)frame, (window, _) => {
            var name = ClassOf(window);
            if (name == "ShellTabWindowClass" || name == "TabWindowClass") tabs.Add(window.ToInt64());
            return true;
        }, IntPtr.Zero);
        return tabs.ToArray();
    }
    public static Dictionary<long, long[]> Frames(HashSet<long> reserve) {
        var frames = new Dictionary<long, long[]>();
        if (!EnumWindows((window, _) => {
            long key = window.ToInt64();
            reserve?.Add(key);
            var name = ClassOf(window);
            if (name == "CabinetWClass" || name == "ExploreWClass") {
                var tabs = Tabs(key);
                reserve?.UnionWith(tabs);
                frames[key] = tabs;
            }
            return true;
        }, IntPtr.Zero)) throw new InvalidOperationException("Cannot enumerate top-level windows.");
        return frames;
    }
}
'@
}

function Get-SgExplorerPath([string] $Path) {
    # Shell namespace objects (Home, Quick Access etc.) are not filesystem paths.
    if ($Path -cmatch '^[a-zA-Z]:[\\/]') {
        return [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($Path))
    }
}

function Test-SgExplorerScope($Observation, [string] $Path) {
    return $Path.Equals($Observation.Root, [StringComparison]::OrdinalIgnoreCase) -or
        $Path.StartsWith($Observation.Root + '\', [StringComparison]::OrdinalIgnoreCase)
}

function Read-SgExplorerView($Observation, $View, [long] $Frame, [long[]] $Tabs) {
    $document = $View.Document
    $directory = Get-SgExplorerPath $document.Folder.Self.Path
    if (!$directory -or !(Test-SgExplorerScope $Observation $directory)) {
        # A frame also used outside the fixture is never ours to close.
        [void]$Observation.Shared.Add($Frame)
        return
    }
    $selection = $document.SelectedItems()
    $selectedCount = $selection.Count
    $selectedPath = $null
    if ($selectedCount -eq 1) {
        $path = Get-SgExplorerPath $selection.Item(0).Path
        if ($path -and (Test-SgExplorerScope $Observation $path)) { $selectedPath = $path }
    }
    if ($selection.Count -ne $selectedCount -or
        ![StringComparer]::OrdinalIgnoreCase.Equals($directory, (Get-SgExplorerPath $View.Document.Folder.Self.Path))) {
        throw 'View changed during enumeration.'
    }
    return [pscustomobject]@{
        Hwnd = $Frame
        Visible = [SgExplorerNative]::IsWindowVisible($Frame)
        Tab = if ($Tabs.Length -eq 1) { $Tabs[0] } else { 0L }
        Directory = $directory
        SelectedPath = $selectedPath
        SelectedCount = $selectedCount
    }
}

function Test-SgExplorerMatch($Row, [string] $Folder, [string] $File) {
    return $Row.Visible -and [StringComparer]::OrdinalIgnoreCase.Equals($Row.Directory, $Folder) -and
        (!$File -or ($Row.SelectedCount -eq 1 -and [StringComparer]::OrdinalIgnoreCase.Equals($Row.SelectedPath, $File)))
}

function Get-SgExplorerSnapshot($Observation, [switch] $Baseline, [long] $ForClose = 0) {
    $ErrorActionPreference = 'Stop'
    # Only the requested fixture's paths leave this function. Read SelectedItems
    # exclusively for those folders. Never enumerate files in any folder.
    $rows = [Collections.Generic.List[object]]::new()
    $counts = @{}
    $browser = $null
    try {
        $reserve = if ($Baseline) { ,$Observation.Reserved } else { $null }
        $frames = [SgExplorerNative]::Frames($reserve)
        $shell = [Activator]::CreateInstance([type]::GetTypeFromProgID('Shell.Application', $true))
        $views = $shell.Windows()
        $count = $views.Count
        for ($index = 0; $index -lt $count; $index++) {
            $view = $views.Item($index)
            $frame = [SgExplorerNative]::Frame($view.HWND)
            if (!$frame) { throw 'Detached view.' }
            if (!$frames.ContainsKey($frame)) { continue }
            $counts["$frame"] = 1 + [int]$counts["$frame"]
            $row = Read-SgExplorerView $Observation $view $frame $frames[$frame]
            if (!$row) { continue }
            $rows.Add($row)
            if ($frame -eq $ForClose) { $browser = $view }
        }
        if ($count -ne $views.Count) { throw 'Shell window list changed.' }
        foreach ($frame in $frames.Keys) {
            if (!$counts["$frame"] -and [SgExplorerNative]::IsWindowVisible($frame)) {
                throw 'A visible Explorer window could not be inspected.'
            }
            if ($frames[$frame].Length -gt 1 -or $counts["$frame"] -gt 1) {
                [void]$Observation.Shared.Add($frame)
            }
        }
        if ($Baseline) { [void][SgExplorerNative]::Frames($reserve) }
        return [pscustomobject]@{ Rows = $rows.ToArray(); Frames = $frames; Counts = $counts; Browser = $browser }
    } catch {
        # COM errors may contain unrelated window information.
        throw 'Unable to obtain a consistent Windows Explorer snapshot.'
    }
}

function Reset-SgExplorerBaseline {
    param([Parameter(Mandatory)] $Observation)
    $state = Get-SgExplorerSnapshot $Observation -Baseline
    $Observation.Baseline = [pscustomobject]@{ Rows = $state.Rows; Counts = $state.Counts }
}

function New-SgExplorerObservation {
    param([Parameter(Mandatory)] [string] $Root)
    $path = Get-SgExplorerPath $Root
    if (!$path -or $path -eq [IO.Path]::GetPathRoot($path) -or ![IO.Directory]::Exists($path)) {
        throw 'An existing, dedicated local fixture directory is required.'
    }
    $observation = [pscustomobject]@{
        Root = $path
        Reserved = [Collections.Generic.HashSet[long]]::new()
        Shared = [Collections.Generic.HashSet[long]]::new()
        Baseline = $null
        Hits = @{}
    }
    Reset-SgExplorerBaseline $observation
    if ($observation.Baseline.Rows.Count) { throw 'Explorer already has a view in this fixture.' }
    return $observation
}

function Wait-SgExplorerResult {
    param(
        [Parameter(Mandatory)] $Observation,
        [Parameter(Mandatory)] [string] $Directory,
        [string] $SelectedPath,
        [ValidateRange(1, 120)] [int] $TimeoutSeconds = 15
    )
    $folder = Get-SgExplorerPath $Directory
    if (!$folder -or !(Test-SgExplorerScope $Observation $folder) -or ![IO.Directory]::Exists($folder)) {
        throw 'Expected Explorer directory must exist within this fixture.'
    }
    $file = $null
    if ($PSBoundParameters.ContainsKey('SelectedPath')) {
        $file = Get-SgExplorerPath $SelectedPath
        if (!$file -or ![StringComparer]::OrdinalIgnoreCase.Equals([IO.Path]::GetDirectoryName($file), $folder) -or
            ![IO.File]::Exists($file)) {
            throw 'Expected selection must be an existing direct child of the expected directory.'
        }
    }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $previous = $null
    do {
        $match = $null
        try { $state = Get-SgExplorerSnapshot $Observation } catch { $state = $null }
        if ($state) {
            foreach ($row in $state.Rows) {
                if (!(Test-SgExplorerMatch $row $folder $file)) { continue }
                $stale = $false
                foreach ($old in $Observation.Baseline.Rows) {
                    if ($old.Hwnd -eq $row.Hwnd -and (Test-SgExplorerMatch $old $folder $file)) {
                        $stale = $true
                    }
                }
                if (!$stale) { $match = $row; break }
            }
        }
        if ($match -and $previous -and $match.Hwnd -eq $previous.Hwnd -and $match.Tab -eq $previous.Tab) {
            $Observation.Hits["$($match.Hwnd)"] = $match
            return [pscustomobject]@{
                Method = 'Shell.Application.Windows'
                Confirmed = $true
                Hwnd = $match.Hwnd
                NewWindow = !$Observation.Reserved.Contains($match.Hwnd)
                Directory = $match.Directory
                SelectedCount = $match.SelectedCount
                SelectedPath = $match.SelectedPath
            }
        }
        $previous = $match
        Start-Sleep -Milliseconds 100
    } while ($timer.Elapsed.TotalSeconds -lt $TimeoutSeconds)
    throw 'Explorer did not show a fresh, stable match for the expected directory and selection.'
}

function Assert-SgExplorerUnopened {
    param(
        [Parameter(Mandatory)] $Observation,
        [ValidateRange(100, 60000)] [int] $TimeoutMilliseconds = 1800
    )
    if ($Observation.Baseline.Rows.Count) { throw 'A negative check requires a fresh fixture.' }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $samples = 0
    do {
        if ($samples) { Start-Sleep -Milliseconds 100 }
        $state = Get-SgExplorerSnapshot $Observation
        $samples++
        if ($state.Rows.Count) { throw 'Explorer unexpectedly visited the fixture.' }
        foreach ($frame in $state.Frames.Keys) {
            if (!$Observation.Reserved.Contains($frame) -or
                $state.Counts["$frame"] -gt $Observation.Baseline.Counts["$frame"]) {
                throw 'A new Explorer window or view appeared during the negative check.'
            }
            foreach ($tab in $state.Frames[$frame]) {
                if (!$Observation.Reserved.Contains($tab)) { throw 'A new Explorer tab appeared during the negative check.' }
            }
        }
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMilliseconds -or $samples -lt 2)
    return [pscustomobject]@{ Confirmed = $true; Samples = $samples; ElapsedMilliseconds = $timer.ElapsedMilliseconds }
}

function Close-SgExplorerWindows {
    param(
        [Parameter(Mandatory)] $Observation,
        [ValidateRange(1, 60)] [int] $TimeoutSeconds = 8
    )
    $closed = 0
    $preserved = 0
    foreach ($hit in $Observation.Hits.Values) {
        $frame = $hit.Hwnd
        # No fallback close by HWND, process, keyboard or active tab. An old
        # frame, a detached old tab or an ambiguous frame is always preserved.
        if (!$hit.Tab -or $hit.SelectedCount -gt 1 -or ($hit.SelectedCount -and !$hit.SelectedPath) -or
            $Observation.Reserved.Contains($frame) -or $Observation.Reserved.Contains($hit.Tab) -or
            $Observation.Shared.Contains($frame)) { $preserved++; continue }
        $state = Get-SgExplorerSnapshot $Observation -ForClose $frame
        $rows = @($state.Rows | Where-Object Hwnd -EQ $frame)
        if ($rows.Count -ne 1 -or $state.Counts["$frame"] -ne 1 -or !$state.Browser -or
            $Observation.Shared.Contains($frame) -or $rows[0].Tab -ne $hit.Tab -or
            $rows[0].SelectedCount -ne $hit.SelectedCount -or
            !(Test-SgExplorerMatch $rows[0] $hit.Directory $hit.SelectedPath)) { $preserved++; continue }
        try {
            $row = Read-SgExplorerView $Observation $state.Browser $frame $state.Frames[$frame]
            $tabs = [SgExplorerNative]::Tabs($frame)
            if (!$row -or !(Test-SgExplorerMatch $row $hit.Directory $hit.SelectedPath) -or
                $row.SelectedCount -ne $hit.SelectedCount -or
                $tabs.Length -ne 1 -or $tabs[0] -ne $hit.Tab -or
                [SgExplorerNative]::Frame($state.Browser.HWND) -ne $frame) { $preserved++; continue }
            $state.Browser.Quit()
        } catch { throw 'Unable to verify and close this Explorer view.' }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while ([SgExplorerNative]::IsWindow($frame)) {
            if ($timer.Elapsed.TotalSeconds -ge $TimeoutSeconds) { throw 'The verified Explorer window did not close.' }
            Start-Sleep -Milliseconds 100
        }
        $closed++
    }
    return [pscustomobject]@{ Closed = $closed; Preserved = $preserved }
}
