#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateSet('All','Ordinary','ReadOnly')][string]$Case='All',
    [ValidateRange(15,180)][int]$TimeoutSeconds=50
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
. "$PSScriptRoot\history-probe.ps1"

# WindowProbe.Key posts directly to its child. Supply the two modifiers
# only in that child's private desktop queue. Never activate the desktop.
if (!('SgDiffPage' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class SgDiffPage {
    [StructLayout(LayoutKind.Sequential)]
    struct Message {
        public IntPtr window;
        public uint id;
        public IntPtr wParam, lParam;
        public uint time;
        public int x, y;
        public uint reserved;
    }
    delegate bool Visit(IntPtr window, IntPtr arg);
    [DllImport("kernel32")] static extern uint GetCurrentThreadId();
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr window, out int pid);
    [DllImport("user32")] static extern bool EnumDesktopWindows(IntPtr desktop, Visit visit, IntPtr arg);
    [DllImport("user32", SetLastError=true, CharSet=CharSet.Unicode)]
    static extern bool GetUserObjectInformation(IntPtr obj, int index, StringBuilder name, int size, out int needed);
    [DllImport("user32", SetLastError=true)] static extern bool SetThreadDesktop(IntPtr desktop);
    [DllImport("user32", CharSet=CharSet.Unicode)]
    static extern bool PeekMessage(out Message msg, IntPtr window, uint first, uint last, uint remove);
    [DllImport("user32", SetLastError=true)] static extern bool AttachThreadInput(uint from, uint to, bool attach);
    [DllImport("user32", SetLastError=true)] static extern bool GetKeyboardState([Out] byte[] keys);
    [DllImport("user32", SetLastError=true)] static extern bool SetKeyboardState(byte[] keys);

    static void Check(bool ok, string action) {
        if (!ok) throw new Win32Exception(Marshal.GetLastWin32Error(), action);
    }
    public static void Press(object probe, string exe, string events, bool next) {
        var type = probe.GetType();
        if (!type.IsSealed || type.FullName != "RevGroveProbe") throw new ArgumentException("Expected RevGroveProbe");
        const BindingFlags flags = BindingFlags.Instance | BindingFlags.NonPublic;
        var child = (Process)type.GetProperty("Child").GetValue(probe);
        var desktop = (IntPtr)type.GetField("desktop",flags).GetValue(probe);
        var hwnd = (IntPtr)type.GetField("hwnd",flags).GetValue(probe);
        if (child == null || child.HasExited || hwnd == IntPtr.Zero || desktop == IntPtr.Zero ||
            !String.Equals(child.MainModule.FileName,exe,StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException("Expected this test's copied EXE");
        var read = (Func<string,string[]>)type.GetMethod("ReadRecords").CreateDelegate(typeof(Func<string,string[]>));
        var key = (Action<int>)type.GetMethod("Key").CreateDelegate(typeof(Action<int>),probe);
        uint Owner() {
            var label = new StringBuilder(128);
            Check(GetUserObjectInformation(desktop,2,label,label.Capacity*2,out _),"Missing private desktop");
            string name = label.ToString();
            bool found = false;
            EnumDesktopWindows(desktop,(w,_) => { found |= w == hwnd; return !found; },IntPtr.Zero);
            uint thread = GetWindowThreadProcessId(hwnd,out int pid);
            if (!found || thread == 0 || pid != child.Id || child.HasExited ||
                !name.StartsWith("SGBench",StringComparison.Ordinal) || !Guid.TryParseExact(name.Substring(7),"N",out _))
                throw new InvalidOperationException("Expected owned SGBench window");
            return thread;
        }
        uint target = Owner();
        Exception failure = null;
        var worker = new Thread(() => {
            try {
                Check(SetThreadDesktop(desktop),"Join private desktop");
                uint current = GetCurrentThreadId();
                var saved = new byte[256];
                PeekMessage(out _,IntPtr.Zero,0,0,0);
                if (target != Owner()) throw new InvalidOperationException("UI thread changed");
                Check(AttachThreadInput(current,target,true),"Attach private queue");
                try {
                    Check(GetKeyboardState(saved),"Save private keyboard state");
                    try {
                        int start = read(events).Length;
                        var keys = new byte[256];
                        keys[0x11] = keys[0xa2] = keys[0x12] = keys[0xa4] = 0x80;
                        Check(SetKeyboardState(keys),"Set private Ctrl and Alt");
                        key(next ? 0x22 : 0x21);
                        string expected = next ? "\tdiff-file-next" : "\tdiff-file-prev";
                        var timer = Stopwatch.StartNew();
                        do {
                            var records = read(events);
                            for (int i=start; i<records.Length; i++)
                                if (records[i].EndsWith(expected,StringComparison.Ordinal)) return;
                            Thread.Sleep(15);
                        } while (timer.ElapsedMilliseconds < 6000 && !child.HasExited);
                        throw new TimeoutException("No fresh file navigation event");
                    } finally { Check(SetKeyboardState(saved),"Restore private keyboard state"); }
                } finally { Check(AttachThreadInput(current,target,false),"Detach private queue"); }
            } catch (Exception ex) { failure = ex; }
        });
        worker.Start();
        worker.Join();
        if (failure != null) throw new InvalidOperationException("Private Ctrl+Alt+Page failed: "+failure.Message,failure);
    }
}
'@
}

function New-AdjacentFixture {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main','.')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Diff')
    $null=Invoke-CheckoutGit @('config','--local','user.email','diff@example.invalid')
    $null=New-Item -ItemType Directory -Path "$repo\z"
    # Source IDs 0,1,2,3 in Git and flat order. The tree places z/ before the root file.
    $rootName='00-'+('较长的中文文件名 '*7)+'sample.txt'
    $names=@($rootName,'z/10-note.txt','z/20-pixel.bmp','z/30-note.txt')
    $lf=[char]10
    # One 24-bit BGR pixel, with a four-byte aligned scanline.
    $pixel=[byte[]]::new(58)
    $pixel[0]=66; $pixel[1]=77; $pixel[2]=58; $pixel[10]=54; $pixel[14]=40
    $pixel[18]=1; $pixel[22]=1; $pixel[26]=1; $pixel[28]=24; $pixel[34]=4
    foreach ($v in 1,2,3) {
        [IO.File]::WriteAllText((Join-Path $repo $rootName),"root $v$lf")
        [IO.File]::WriteAllText("$repo\z\10-note.txt","notes $v$lf")
        $pixel[54]=[byte]($v*40)
        [IO.File]::WriteAllBytes("$repo\z\20-pixel.bmp",$pixel)
        if ($v -lt 3) {
            $space=' '*$v
            [IO.File]::WriteAllText("$repo\z\30-note.txt","indent$($space)text$lf")
        }
        $null=Invoke-CheckoutGit @('add','--','.')
        if ($v -lt 3) { $null=Invoke-CheckoutGit @('commit','--no-gpg-sign','-q','-m',"revision $v") }
    }
    [IO.File]::WriteAllText((Join-Path $repo $rootName),"working root$lf")
    [IO.File]::WriteAllText("$repo\z\10-note.txt","working note$lf")
    [IO.File]::WriteAllText("$repo\z\30-note.txt","working text$lf")
    [IO.File]::WriteAllText("$repo\z\40-新文件.txt","untracked$lf")
    $rows=Invoke-CheckoutGit @('-c','core.quotePath=false','diff','--name-only','HEAD','HEAD^','--')
    Test-CheckoutValue ($rows -replace '\r','') ($names -join $lf) 'exact comparison file IDs'
    $status=Invoke-CheckoutGit @('status','--porcelain=v1','-z','--untracked-files=all')
    $expected=@("MM $rootName",'MM z/10-note.txt','M  z/20-pixel.bmp',' M z/30-note.txt','?? z/40-新文件.txt')
    Test-CheckoutValue $status (($expected -join [char]0)+[char]0) 'distinct staged and unstaged lists'
}

function Get-AdjacentProof {
    $data=[ordered]@{
        Refs=Invoke-CheckoutGit @('show-ref','--head')
        Reflog=Invoke-CheckoutGit @('reflog','show','--all','--format=%H %gs')
        Status=Invoke-CheckoutGit @('status','--porcelain','--untracked-files=all')
    }
    $paths=Invoke-CheckoutGit @('-c','core.quotePath=false','ls-files','--cached','--others','--exclude-standard')
    foreach ($path in @('.git/index','.git/config')+($paths -split '\r?\n')) {
        $data[$path]=(Get-FileHash -LiteralPath (Join-Path $repo $path)).Hash
    }
    $data | ConvertTo-Json -Compress
}

function Assert-AdjacentFrame(
    [string]$Pane,[int]$Index,[string]$Kind,[string]$Enabled,
    [string[]]$Also=@(),[string[]]$Absent=@()
) {
    $with=@("diff-files-$Pane","diff-current-file-$Index",'diff-file-prev','diff-file-next')+$Also
    $without=@('diff-loading','diff-read-failed','plan-confirm','run-action','patch-confirm','commit-rail')+$Absent
    foreach ($dir in 'prev','next') {
        if ($Enabled -eq 'both' -or $Enabled -eq $dir) { $without+="diff-file-$dir-disabled" }
        else { $with+="diff-file-$dir-disabled" }
    }
    switch ($Kind) {
        'image' { $with+='media-native'; $without+='encoding','diff-empty-text' }
        'text'  { $with+='encoding','双栏','whitespace'; $without+='media-native','diff-empty-text' }
        'empty' { $with+='diff-empty-text','diff-reset'; $without+='media-native' }
        default { throw "Unknown content type $Kind" }
    }
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $with -Absent $without
    $report.Checks.Add("$Pane source $Index $Kind enabled $Enabled")
}

function Step-AdjacentFile([string]$Direction,[string]$Pane,[int]$Index,[string]$Kind,[string]$Enabled,[switch]$Keyboard) {
    $ready=Get-CheckoutCount 'diff-ready'
    if ($Keyboard) {
        [SgDiffPage]::Press($probe,$exe,$events,($Direction -eq 'next'))
        $report.Checks.Add("Private Ctrl+Alt+Page $Direction")
    } else { Invoke-CheckoutStep "diff-file-$Direction" "diff-file-$Direction" }
    Wait-CheckoutCondition "new $Kind preview request completed" { (Get-CheckoutCount 'diff-ready') -gt $ready }
    Assert-AdjacentFrame $Pane $Index $Kind $Enabled
}

function Assert-AdjacentBlocked([string]$Direction) {
    $before=Get-CheckoutCount 'diff-ready'
    $actions=Get-CheckoutCount "diff-file-$Direction"
    Invoke-CheckoutClick "diff-file-$Direction-disabled"
    Test-CheckoutValue (Get-CheckoutCount "diff-file-$Direction") $actions "disabled $Direction did not navigate"
    Test-CheckoutValue (Get-CheckoutCount 'diff-ready') $before "disabled $Direction did not start a new preview"
}

function Test-AdjacentNarrow {
    $scale=$probe.PixelScale()
    $probe.Resize([int](850*$scale),[int](582*$scale))
    $seen=@{Last=''}
    Wait-CheckoutCondition 'minimum width, long filename and every Diff control fully visible' {
        $client=$probe.ClientSizeDips()
        if ($client[0] -lt 820 -or $client[0] -gt 870) {return $false}
        $f=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        $end=0
        $sig=''
        foreach ($name in 'diff-file-prev','diff-file-next','diff-current-file-0','encoding','whitespace','单栏','双栏') {
            $box=$f[$name]
            $min=if ($name -like 'diff-file-*') {21} else {28}
            if (!$box -or $box[2] -lt $min -or $box[3] -lt 12 -or $box[0]-$box[2]/2 -lt $end-1) {return $false}
            $end=$box[0]+$box[2]/2
            $sig+='/'+($box -join ',')
        }
        if ($end -gt $client[0]+1 -or $client[0]-$end -gt 17) {return $false}
        if ($sig -cne $seen.Last) { $seen.Last=$sig; return $false }
        $report.NarrowClient=$client
        $report.NarrowGeometry=$sig
        return $true
    }
    Step-AdjacentFile prev history 3 text both
    Step-AdjacentFile next history 0 text prev
    $probe.Resize([int](1536*$scale),[int](940*$scale))
    Wait-CheckoutCondition 'wide previous and next buttons include their captions' {
        $a=Get-CheckoutRegion 'diff-file-prev'
        $b=Get-CheckoutRegion 'diff-file-next'
        $a -and $b -and $a[2] -gt 50 -and $b[2] -gt 50
    }
}

function Test-AdjacentHistory {
    Assert-AdjacentFrame history 0 text prev -Also 'commit-1'
    Assert-AdjacentBlocked next
    Step-AdjacentFile prev history 3 text both
    Step-AdjacentFile next history 0 text prev
    Invoke-CheckoutClick 'commit-1' -Secondary
    Invoke-CheckoutStep 'commit-head' 'compare-snapshots'
    Assert-AdjacentFrame history 0 text prev -Also 'leave-compare'
    Test-AdjacentNarrow
    Step-AdjacentFile prev history 3 text both
    Invoke-CheckoutStep 'whitespace' 'diff-ready'
    Assert-AdjacentFrame history 3 empty both
    Step-AdjacentFile prev history 2 image both
    Step-AdjacentFile next history 3 empty both
    Invoke-CheckoutStep 'diff-reset' 'diff-ready'
    Assert-AdjacentFrame history 3 text both -Absent 'diff-reset'
    Step-AdjacentFile next history 0 text prev
    Invoke-CheckoutClick 'change-fold-all'
    Assert-AdjacentFrame history 0 text none -Absent 'file-1'
    Assert-AdjacentBlocked prev
    Invoke-CheckoutClick 'change-fold-all'
    Assert-AdjacentFrame history 0 text prev -Also 'file-1'
    Invoke-CheckoutStep 'change-dir-0' 'change-selection count=3'
    Assert-AdjacentFrame history 0 text none
    Assert-AdjacentBlocked prev
    Invoke-CheckoutStep 'file-1' 'diff-ready'
    Assert-AdjacentFrame history 1 text next
    Invoke-CheckoutClick 'change-filter'
    Send-CheckoutFieldText 'change-filter-input' 'change-clear' 'note'
    Assert-AdjacentFrame history 1 text next -Also 'file-1','file-3' -Absent 'file-0','file-2'
    $probe.Key(13)
    Wait-CheckoutCondition 'Enter accepted the filtered selection' { !(Get-CheckoutRegion 'text-input-ready') }
    Step-AdjacentFile next history 3 text prev -Keyboard
    Assert-AdjacentBlocked next
    Step-AdjacentFile prev history 1 text next
    Invoke-CheckoutClick 'change-clear'
    Invoke-CheckoutClick 'change-view'
    Assert-AdjacentFrame history 1 text both -Absent 'change-fold-all'
    Step-AdjacentFile prev history 0 text next
    Step-AdjacentFile next history 1 text both
    Invoke-CheckoutClick 'change-view'
    Assert-AdjacentFrame history 1 text next -Also 'change-fold-all'
    Invoke-CheckoutClick '查找'
    Assert-AdjacentFrame history 1 text none -Also 'diff-find-input'
    Assert-AdjacentBlocked next
    $probe.Key(27)
    Assert-AdjacentFrame history 1 text next -Absent 'diff-find-input'
    Invoke-CheckoutClick 'toggle-files'
    Assert-AdjacentFrame history 1 text next -Absent 'change-view'
    Step-AdjacentFile next history 2 image both
    Step-AdjacentFile prev history 1 text next
    Invoke-CheckoutClick 'toggle-files'
    Assert-AdjacentFrame history 1 text next -Also 'file-1','leave-compare'
}

function Test-AdjacentLocal {
    Invoke-CheckoutStep 'local' 'diff-ready'
    Assert-AdjacentFrame worktree 1 text next -Also 'pane-worktree','pane-index'
    Assert-AdjacentBlocked prev
    Step-AdjacentFile next worktree 2 text both
    Step-AdjacentFile next worktree 3 text both
    Step-AdjacentFile next worktree 0 text prev
    Assert-AdjacentBlocked next
    Invoke-CheckoutStep '已暂存' 'diff-ready'
    Assert-AdjacentFrame index 0 text prev
    Step-AdjacentFile prev index 2 image both
    Step-AdjacentFile prev index 1 text next
    Assert-AdjacentBlocked prev
    Step-AdjacentFile next index 2 image both
    Step-AdjacentFile next index 0 text prev
    Assert-AdjacentBlocked next
    Invoke-CheckoutStep '未暂存' 'diff-ready'
    Assert-AdjacentFrame worktree 0 text prev
    Step-AdjacentFile prev worktree 3 text both -Keyboard
}

function Test-AdjacentWindow([string]$Mode) {
    . "$PSScriptRoot\checkout-probe.ps1" -Suite diff-adjacent -RustExe $script:RustExe -TimeoutSeconds $script:TimeoutSeconds
    $report.Mode=$Mode
    $ro=$Mode -eq 'ReadOnly'
    try {
        New-AdjacentFixture
        $before=Get-AdjacentProof
        $start=New-CheckoutProcess $exe
        $start.Environment['REVGROVE_DATA_DIR']="$run\data"
        $start.Environment['REVGROVE_UI_LAYOUT']=$layout
        $start.Environment['REVGROVE_TIMINGS']=$events
        $probe.Start($start,$repo,$ro)
        Wait-CheckoutCondition 'history and initial patch' {
            (Get-CheckoutCount 'history-complete') -and (Get-CheckoutCount 'diff-ready') -and $probe.OwnsWindow()
        }
        Test-CheckoutValue ($probe.Title.Contains('只读')) $ro 'expected window mode'
        Test-AdjacentHistory
        Test-AdjacentLocal
        $report.ExitCode=Close-CheckoutPhase $Mode
        Test-CheckoutValue ((Get-AdjacentProof) -ceq $before) $true 'refs, reflog, index, config, working files and untracked file unchanged'
        if ($ro) { Test-CheckoutValue (Test-Path -LiteralPath "$run\data\session.json") $false 'no read-only session write' }
        if ([RevGroveProbe]::ReadRecords($events) -match '\t(write-|plan-confirmed|drop-stage|drop-unstage|error |checkout-unavailable)') {
            throw 'Unexpected error or write action'
        }
        $report.Passed=$true
    } catch {
        $report.Failure=$_.Exception.Message
        throw
    } finally {
        try {
            if ($null -ne $probe.Child -and !$report.Contains('Closures')) {
                $report.ExitCode=Close-CheckoutPhase $Mode
            }
        } finally {
            $probe.Dispose()
            $report.Forced=$probe.Forced
            if ($report.Forced -or $report.ExitCode -ne 0) { $report.Passed=$false }
            $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8NoBOM
        }
    }
    if (!$report.Passed) {throw "Unexpected close. See $run"}
    Write-Host "PASS $Mode $($report.Checks.Count) checks. See $run"
}

foreach ($mode in 'Ordinary','ReadOnly') {
    if ($Case -eq 'All' -or $Case -eq $mode) {Test-AdjacentWindow $mode}
}
