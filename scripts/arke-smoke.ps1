#Requires -Version 7.2
# Explicit interactive test. Leave one visible Arke 0.15.2 window with its
# last tab active. All tabs must be single-pane Home or folder views without
# edits. Existing selections must stay unchanged throughout the run.
# Leave the mouse and keyboard alone during this run.
# Arke may remember the test folders in its own recent/closed-tab history.
# The RevGrove child runs on its private desktop. Only that child navigates.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $RustExe,
    [Parameter(Mandatory)] [ValidatePattern('^[A-Fa-f0-9]{64}$')] [string] $ExpectedSHA256,
    [Parameter(Mandatory)] [string] $ArkeExe
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or ![Environment]::UserInteractive) { throw 'An interactive Windows session is required.' }
if ((Get-FileHash -LiteralPath $RustExe).Hash -ne $ExpectedSHA256) { throw 'Unexpected RevGrove executable.' }
$arkeFile = Get-Item -LiteralPath $ArkeExe
$arkeVersion = $arkeFile.VersionInfo
if ($arkeFile.Name -ne 'arke.exe' -or $arkeVersion.FileMajorPart -ne 0 -or
    $arkeVersion.FileMinorPart -ne 15 -or $arkeVersion.FileBuildPart -ne 2) {
    throw 'Supply the installed Arke 0.15.2 executable.'
}
$ArkeExe = $arkeFile.FullName
. "$PSScriptRoot\checkout-probe.ps1" -Suite explorer -RustExe $RustExe -TimeoutSeconds 35
$report.ArkeSHA256 = (Get-FileHash -LiteralPath $ArkeExe).Hash
$report.ArkeVersion = '0.15.2'
$report.Inputs = & "$PSScriptRoot\window-inputs.ps1"
$report.ArkeChecks = [Collections.Generic.List[object]]::new()
$report.Stage = 'preflight'
$linked = Join-Path $sample '关联 工作树 02'
$leaf = '变更 100% & (1), 中文.cmd'
$changed = Join-Path $repo $leaf

if (!('SgArkeWindow' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class SgArkeWindow {
    [StructLayout(LayoutKind.Sequential)] struct LastInput { public uint Size, Time; }
    [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref LastInput data);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern IntPtr GetLastActivePopup(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd, StringBuilder name, int size);

    public static uint InputTime() {
        var data = new LastInput { Size = (uint)Marshal.SizeOf<LastInput>() };
        if (!GetLastInputInfo(ref data)) throw new InvalidOperationException("Cannot verify desktop input.");
        return data.Time;
    }
    public static int Owner(IntPtr hwnd) {
        if (GetWindowThreadProcessId(hwnd, out int pid) == 0 || pid == 0)
            throw new InvalidOperationException("Arke window unavailable.");
        return pid;
    }
    public static void Guard(IntPtr hwnd, int pid, uint stamp, bool foreground) {
        var name = new StringBuilder(64);
        var popup = GetLastActivePopup(hwnd);
        if (Owner(hwnd) != pid || GetClassName(hwnd, name, name.Capacity) == 0 || name.ToString() != "ArkeWindow"
            || !IsWindowVisible(hwnd) || !IsWindowEnabled(hwnd) || IsIconic(hwnd)
            || (popup != hwnd && IsWindowVisible(popup)) || (foreground && GetForegroundWindow() != hwnd))
            throw new InvalidOperationException("Arke window, visibility or foreground changed.");
        if (InputTime() != stamp) throw new InvalidOperationException("Desktop input detected. Stopping.");
    }
}
'@
}

# https://github.com/Koimsurai/Arke/blob/v0.15.2/docs/integration.md
# Keep the original paths in memory only. Require the last tab to be the
# active one because removing an appended tab activates its neighbour.
function Read-SgArkeView($State) {
    if ($State -isnot [Collections.IDictionary] -or $State['v'] -isnot [long] -or $State.v -ne 1 -or
        $State.Contains('error') -or $State['windows'] -isnot [array] -or $State.windows.Count -ne 1) {
        throw 'Expected one open Arke window.'
    }
    $w = $State.windows[0]
    if ($w['hwnd'] -isnot [string] -or $w.hwnd -cnotmatch '^0x[0-9a-fA-F]{1,16}$' -or
        !$w['active'] -or $w.active -isnot [bool] -or
        $w['tabs'] -isnot [array] -or !$w.tabs.Count) { throw 'Invalid Arke window state.' }
    $frame = [Convert]::ToInt64($w.hwnd.Substring(2),16)
    if ($frame -le 0) { throw 'Invalid Arke window handle.' }
    $locations = [Collections.Generic.List[string]]::new()
    $selections = [Collections.Generic.List[string[]]]::new()
    foreach ($tab in $w.tabs) {
        $last = $locations.Count -eq $w.tabs.Count - 1
        if ($tab['active'] -isnot [bool] -or $tab.active -ne $last -or $tab['beside'] -or
            $tab['panes'] -isnot [array] -or $tab.panes.Count -ne 1) {
            throw 'Arke needs single-pane tabs with only the last tab active.'
        }
        $pane = $tab.panes[0]
        if ($pane['active'] -isnot [bool] -or !$pane.active -or $pane.Contains('rename') -or
            $pane['selection'] -isnot [array]) {
            throw 'Arke pane, selection or edit changed.'
        }
        foreach ($path in $pane.selection) {
            if ($path -isnot [string] -or ![IO.Path]::IsPathFullyQualified($path)) {
                throw 'An original Arke selection cannot be verified.'
            }
        }
        $selections.Add([string[]]$pane.selection)
        $location = $pane.location
        if ($location['kind'] -isnot [string]) { throw 'Missing Arke location kind.' }
        if ($location.kind -ceq 'home' -and !$location.Contains('path')) {
            $locations.Add('')
        } elseif ($location.kind -ceq 'folder' -and $location['path'] -is [string] -and
                  [IO.Path]::IsPathFullyQualified($location.path)) {
            $locations.Add($location.path)
        } else { throw 'Expected only Home or folder views in Arke.' }
    }
    # Keep the complete per-tab snapshot in memory. Never serialize this view.
    return @{Frame=$frame; Locations=$locations.ToArray(); Selection=$pane.selection; Selections=$selections.ToArray()}
}

function Get-SgArkePhase($Base, $View, [string] $Directory, [string] $SelectedPath) {
    $n = $Base.Locations.Length
    if (!$n -or $Base.Frame -ne $View.Frame -or
        $View.Locations.Length -notin @($n, ($n + 1))) { throw 'Arke window or tab count changed.' }
    for ($i = 0; $i -lt $n; $i++) {
        if (![StringComparer]::Ordinal.Equals($Base.Locations[$i],$View.Locations[$i])) {
            throw 'An original Arke tab changed.'
        }
        $before=$Base.Selections[$i]
        $after=$View.Selections[$i]
        if ($before.Length -ne $after.Length) { throw 'Original selection count changed.' }
        for ($j=0;$j -lt $before.Length;$j++) {
            if (![StringComparer]::Ordinal.Equals($before[$j],$after[$j])) {
                throw 'An original Arke selection changed.'
            }
        }
    }
    if ($View.Locations.Length -eq $n) {
        return 'Original'
    }
    if (!$Directory -or ![StringComparer]::OrdinalIgnoreCase.Equals($Directory,$View.Locations[$n])) {
        throw 'The added tab does not show the requested fixture directory.'
    }
    if ($SelectedPath -and !$View.Selection.Length) { return 'Loading' }
    if ($View.Selection.Length -and (!$SelectedPath -or $View.Selection.Length -ne 1 -or
        $View.Selection[0] -isnot [string] -or ![StringComparer]::OrdinalIgnoreCase.Equals($SelectedPath,$View.Selection[0]))) {
        throw 'Unexpected selection on the added tab.'
    }
    return 'Target'
}

function Assert-SgArkeOwner([switch] $Foreground) {
    if ($owner.HasExited) { throw 'The original Arke process exited.' }
    [SgArkeWindow]::Guard($base.Frame,$owner.Id,$stamp,$Foreground.IsPresent)
}

# Arke's run command is asynchronous and targets the last used window.
# Start the CLI reader first. Recheck a fresh state *and* native foreground
# immediately before releasing the single close request to stdin. Never
# retry, send keystrokes, activate a window, or close anything on failure.
function Invoke-SgArkeApi([switch] $CloseVerified, [string] $Directory, [string] $SelectedPath) {
    $info = [Diagnostics.ProcessStartInfo]::new($ArkeExe)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.ArgumentList.Add('--api')
    $info.ArgumentList.Add('-')
    $info.RedirectStandardInput = $info.RedirectStandardOutput = $info.RedirectStandardError = $true
    $info.StandardInputEncoding = $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false,$true)
    $client = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $client.StandardOutput.ReadToEndAsync()
        $stderr = $client.StandardError.ReadToEndAsync()
        $writer = $client.StandardInput
        try {
            if ($CloseVerified) {
                Assert-SgArkeOwner -Foreground
                $current = Read-SgArkeView (Invoke-SgArkeApi)
                if ((Get-SgArkePhase $base $current $Directory $SelectedPath) -ne 'Target') {
                    throw 'Cannot prove ownership of the active Arke tab.'
                }
                Assert-SgArkeOwner -Foreground
                $writer.WriteLine('{"v":1,"cmd":"run","id":"close_tab"}')
            } else {
                $writer.WriteLine('{"v":1,"cmd":"state","selection":true}')
            }
        } finally { $writer.Close() }
        if (!$client.WaitForExit(8000) -or $client.ExitCode -ne 0 -or
            !$stdout.Wait(1500) -or !$stderr.Wait(1500)) { throw 'Arke API unavailable.' }
        try { $reply = ConvertFrom-Json -InputObject $stdout.Result -AsHashtable -NoEnumerate -Depth 16 }
        catch { throw 'Unreadable Arke reply.' }
        if (!$CloseVerified) { return $reply }
        if ($reply -isnot [Collections.IDictionary] -or $reply['v'] -isnot [long] -or $reply.v -ne 1 -or
            $reply.Contains('error') -or $reply['ok'] -isnot [bool] -or !$reply.ok) {
            throw 'Arke did not accept close_tab.'
        }
    } finally { $client.Dispose() }
}

function Assert-SgArkeOriginal {
    Assert-SgArkeOwner
    $view = Read-SgArkeView (Invoke-SgArkeApi)
    if ((Get-SgArkePhase $base $view) -ne 'Original') { throw 'Arke baseline changed.' }
    Assert-SgArkeOwner
}

function Wait-SgArkePhase([string] $Expected, [string] $Directory, [string] $SelectedPath) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $loading = $false
    do {
        Assert-SgArkeOwner -Foreground:($Expected -eq 'Original')
        $view = Read-SgArkeView (Invoke-SgArkeApi)
        $phase = Get-SgArkePhase $base $view $Directory $SelectedPath
        if ($phase -eq $Expected) {
            Assert-SgArkeOwner -Foreground
            if ($phase -eq 'Target') {
                # Only the new tab's exact fixture paths may leave this function.
                return [ordered]@{
                    Method='Arke API v1 state'; Foreground=$true; ActiveNewTab=$true
                    Directory=$view.Locations[-1]; SelectedCount=$view.Selection.Length
                    SelectedPath=if ($view.Selection.Length) { $view.Selection[0] } else { $null }
                }
            }
            return
        }
        if ($loading -and $phase -ne 'Loading') { throw 'The new Arke tab disappeared.' }
        $loading = $phase -eq 'Loading'
        if ($Expected -eq 'Original' -and $phase -ne 'Target') { throw 'Selection changed during close.' }
        Start-Sleep -Milliseconds 120
    } while ($watch.Elapsed.TotalSeconds -lt 15)
    throw "Arke did not reach $Expected."
}

function Confirm-SgArkeTarget([string] $Name, [string] $Button, [string] $Directory, [string] $SelectedPath) {
    $report.Stage = $Name
    if ($Directory -notin @($repo,$linked) -or ![IO.Directory]::Exists($Directory) -or
        ($SelectedPath -and ($SelectedPath -ne $changed -or $Directory -ne $repo -or ![IO.File]::Exists($SelectedPath)))) {
        throw 'Invalid Arke fixture target.'
    }
    $signal = if ($SelectedPath) { 'explorer-file-accepted' } else { 'explorer-folder-accepted' }
    $prior = Get-CheckoutCount $signal
    $verified = Get-CheckoutCount 'manager-arke-confirmed'
    $proof = [ordered]@{
        Name=$Name; Expected=$Directory; ExpectedSelection=$SelectedPath; Signal=$signal
        Accepted=$false; Evidence=$null; CloseAccepted=$false; Restored=$false
    }
    $report.ArkeChecks.Add($proof)
    Write-Host "Checking $Name"
    Assert-SgArkeOriginal
    Invoke-CheckoutClick $Button
    Wait-CheckoutCondition "$Name accepted" { (Get-CheckoutCount $signal) -eq $prior + 1 }
    Test-CheckoutValue (Get-CheckoutCount 'manager-arke-confirmed') ($verified+1) "$Name used the registered Arke integration"
    Test-CheckoutValue (Get-CheckoutCount 'manager-windows-confirmed') 0 "$Name did not rely on Explorer redirection"
    Test-CheckoutValue (Get-CheckoutCount 'manager-system-requested') 0 "$Name did not delegate an unverified request"
    $proof.Channel='manager-arke-confirmed'
    $proof.Accepted = $true
    $proof.Evidence = Wait-SgArkePhase 'Target' $Directory $SelectedPath
    Start-Sleep -Milliseconds 180
    Invoke-SgArkeApi -CloseVerified -Directory $Directory -SelectedPath $SelectedPath
    $proof.CloseAccepted = $true
    Wait-SgArkePhase 'Original' $Directory $SelectedPath
    Start-Sleep -Milliseconds 180
    Assert-SgArkeOriginal
    $proof.Restored = $true
    if ((Get-CheckoutCount $signal) -ne $prior + 1 -or (Get-CheckoutCount 'manager-arke-confirmed') -ne $verified+1 -or
        [IO.File]::Exists("$repo\unexpected.txt")) {
        throw 'Repeated dispatch or unexpected file execution.'
    }
    $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$run\progress.json" -Encoding utf8NoBOM
}

function Initialize-SgArkeSample {
    $null = Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Arke Fixture')
    $null = Invoke-CheckoutGit @('config','--local','user.email','arke@example.invalid')
    $null = Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    [IO.File]::WriteAllText($changed,"@exit /b 0`r`n")
    $null = Invoke-CheckoutGit @('add','--',$leaf)
    $null = Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m','seed')
    $null = Invoke-CheckoutGit @('worktree','add','-q','-b','topic','--',$linked,'HEAD')
    [IO.File]::WriteAllText($changed,'@echo unexpected>"%~dp0unexpected.txt"'+"`r`n")
    $space = @{name='Arke'; tabs=@($repo,$linked); selected=0; repos=@(
        @{path=$repo;alias='Main A';verified_root=$true},
        @{path=$linked;alias='Topic B';verified_root=$true}
    )}
    @{schema=2;library=@{current=0;spaces=@($space)}} | ConvertTo-Json -Depth 9 |
        Set-Content -LiteralPath "$run\data\session.json" -Encoding utf8NoBOM
    $report.GitRoot = Invoke-CheckoutGit @('rev-parse','--show-toplevel')
    if (!$report.GitRoot.Contains('/') -or [IO.Path]::GetFullPath($report.GitRoot) -ne $repo) {
        throw 'Git spelling not exercised.'
    }
}

function Get-SgArkeRepoState {
    $status = Invoke-CheckoutGit @('status','--porcelain=v1','-z')
    $index = Invoke-CheckoutGit @('ls-files','--stage','-z')
    $topic = Invoke-CheckoutGit @('-C',$linked,'status','--porcelain=v1','-z')
    $head = Invoke-CheckoutGit @('rev-parse','HEAD','topic')
    return @($status,$index,$topic,$head,(Get-FileHash -LiteralPath $changed).Hash) -join '|'
}

$owner = $null
try {
    if ($report.SHA256 -ne $ExpectedSHA256) { throw 'Copy mismatch.' }
    $stamp = [SgArkeWindow]::InputTime()
    $base = Read-SgArkeView (Invoke-SgArkeApi)
    if ($base.Locations -match $id) { throw 'Arke needs a fresh fixture.' }
    $owner = [Diagnostics.Process]::GetProcessById([SgArkeWindow]::Owner($base.Frame))
    if (![StringComparer]::OrdinalIgnoreCase.Equals($owner.MainModule.FileName,$ArkeExe)) {
        throw 'Arke window belongs to a different executable.'
    }
    Assert-SgArkeOriginal
    $report.OriginalTabs = $base.Locations.Length
    $report.Stage = 'fixture'
    Initialize-SgArkeSample
    $before = Get-SgArkeRepoState
    Start-CheckoutWindow ''
    Wait-CheckoutCondition 'verified main and linked repository tabs' {
        (Get-CheckoutRegion 'tab-1') -and (Get-CheckoutRegion 'folder') -and $probe.Title.Contains('Main A')
    }
    Confirm-SgArkeTarget 'toolbar' 'folder' $repo
    Invoke-CheckoutClick 'tab-1'
    Wait-CheckoutCondition 'linked checkout visited' { $probe.Title.Contains('Topic B') -and (Get-CheckoutRegion 'commit-0') }
    Invoke-CheckoutClick 'tab-0'
    Wait-CheckoutCondition 'main checkout active' { $probe.Title.Contains('Main A') -and (Get-CheckoutRegion 'commit-0') }
    Invoke-CheckoutClick 'tab-1' -Secondary
    Confirm-SgArkeTarget 'background-worktree' 'tab-explorer' $linked
    if (!$probe.Title.Contains('Main A')) { throw 'Background action changed the active checkout.' }
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick 'file-0' -Secondary
    Confirm-SgArkeTarget 'file-reveal' 'file-reveal' $repo $changed
    Restart-CheckoutReadOnly
    Wait-CheckoutCondition 'read-only checkout' { $probe.Title.Contains('Main A') -and (Get-CheckoutRegion 'local') }
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick 'file-0' -Secondary
    Confirm-SgArkeTarget 'read-only-file' 'file-reveal' $repo $changed
    $report.Stage = 'integrity'
    Test-CheckoutValue (Get-SgArkeRepoState) $before 'fixture worktrees and command file preserved'
    Assert-SgArkeOriginal
} catch {
    # Raw API data and exception details can contain unrelated window data.
    "Failed during $($report.Stage). No further Arke commands will be sent." |
        Set-Content -LiteralPath "$run\failure.txt" -Encoding utf8NoBOM
    throw
} finally {
    if ($null -ne $owner) { $owner.Dispose() }
    Stop-CheckoutWindow
}
if ($report.Forced -or $report.ExitCode -ne 0 -or $report.ArkeChecks.Count -ne 4 -or
    (Get-FileHash -LiteralPath $exe).Hash -ne $ExpectedSHA256 -or
    (Get-FileHash -LiteralPath $ArkeExe).Hash -ne $report.ArkeSHA256 -or
    ($report.Inputs | ConvertTo-Json -Compress) -cne ((& "$PSScriptRoot\window-inputs.ps1") | ConvertTo-Json -Compress)) {
    throw 'Arke verification incomplete or inputs changed.'
}
$report.Stage = 'complete'
$report.Passed = $true
$report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
Write-Host "PASS $($report.ArkeChecks.Count) Arke targets for $($report.SHA256)"
