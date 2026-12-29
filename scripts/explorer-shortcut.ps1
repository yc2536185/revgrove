#Requires -Version 7.2
# Dot-source after loading WindowProbe.cs. Only the probe's own SGBench window
# is eligible. No arbitrary HWND, arbitrary shortcut or global input fallback.
if (!('SgExplorerShortcut' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class SgExplorerShortcut {
    [StructLayout(LayoutKind.Sequential)]
    struct Message {
        public IntPtr hwnd;
        public uint id;
        public IntPtr wParam, lParam;
        public uint time;
        public int x, y;
        public uint reserved;
    }
    delegate bool Visit(IntPtr hwnd, IntPtr ignored);
    [DllImport("kernel32")] static extern uint GetCurrentThreadId();
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32")] static extern IntPtr GetThreadDesktop(uint thread);
    [DllImport("user32")] static extern bool EnumDesktopWindows(IntPtr desktop, Visit visit, IntPtr ignored);
    [DllImport("user32", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool GetUserObjectInformation(IntPtr obj, int index, StringBuilder name, int size, out int needed);
    [DllImport("user32", SetLastError=true)] static extern bool SetThreadDesktop(IntPtr desktop);
    [DllImport("user32", CharSet=CharSet.Unicode)]
    static extern bool PeekMessage(out Message message, IntPtr hwnd, uint first, uint last, uint remove);
    [DllImport("user32", SetLastError=true)] static extern bool AttachThreadInput(uint from, uint to, bool attach);
    [DllImport("user32", SetLastError=true)] static extern bool GetKeyboardState([Out] byte[] keys);
    [DllImport("user32", SetLastError=true)] static extern bool SetKeyboardState(byte[] keys);
    [DllImport("user32")] static extern short GetKeyState(int key);
    [DllImport("user32", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr key, IntPtr flags);

    static void Check(bool ok, string action) {
        if (!ok) throw new Win32Exception(Marshal.GetLastWin32Error(), action);
    }
    static string PrivateName(IntPtr desktop) {
        var name = new StringBuilder(128);
        Check(GetUserObjectInformation(desktop, 2 /* UOI_NAME */, name, name.Capacity * 2, out _),
              "Cannot identify the test desktop");
        string value = name.ToString();
        if (value.Length != 39 || !value.StartsWith("SGBench", StringComparison.Ordinal)
            || !Guid.TryParseExact(value.Substring(7), "N", out _))
            throw new InvalidOperationException("Expected the probe's private SGBench desktop");
        return value;
    }

    public static void Invoke(object probe, string events) {
        // Add-Type compiles the probe in its own in-memory assembly. Keep its
        // handles private and fail closed if its layout or ownership changes.
        var type = probe.GetType();
        if (!type.IsSealed || type.FullName != "RevGroveProbe")
            throw new ArgumentException("Expected RevGroveProbe");
        const BindingFlags fields = BindingFlags.Instance | BindingFlags.NonPublic;
        var child = (Process)type.GetProperty("Child").GetValue(probe);
        var desktop = (IntPtr)type.GetField("desktop", fields).GetValue(probe);
        var hwnd = (IntPtr)type.GetField("hwnd", fields).GetValue(probe);
        if (child == null || child.HasExited || desktop == IntPtr.Zero || hwnd == IntPtr.Zero)
            throw new InvalidOperationException("Missing private probe window");
        var read = (Func<string,string[]>)type.GetMethod("ReadRecords").CreateDelegate(typeof(Func<string,string[]>));
        string expected = PrivateName(desktop);
        uint Owner() {
            uint tid = GetWindowThreadProcessId(hwnd, out int pid);
            if (tid == 0 || child.HasExited || pid != child.Id || PrivateName(desktop) != expected)
                throw new InvalidOperationException("Test window ownership changed");
            // GetThreadDesktop is not a transferable desktop handle for a
            // foreign process. Verify its window against our owned desktop.
            bool found = false;
            EnumDesktopWindows(desktop, (window, _) => { found |= window == hwnd; return !found; }, IntPtr.Zero);
            if (!found) throw new InvalidOperationException("Test window left the probe desktop");
            return tid;
        }
        uint target = Owner();

        void Key(int key, int scan, bool down) {
            if (Owner() != target) throw new InvalidOperationException("Test UI thread changed");
            int flags = 1 | (scan << 16) | (down ? 0 : unchecked((int)0xc0000000));
            Check(PostMessage(hwnd, down ? 0x100u : 0x101u, new IntPtr(key), new IntPtr(flags)),
                  "Posting a private Ctrl+E message failed");
        }
        void Chord() {
            const int Ctrl = 0x11, LeftCtrl = 0xa2, E = 0x45;
            var saved = new byte[256];
            Check(GetKeyboardState(saved), "Cannot save private keyboard state");
            var keys = new byte[256];
            keys[Ctrl] = keys[LeftCtrl] = 0x80;
            int offset = read(events).Length;
            bool ctrlDown = false, eDown = false;
            try {
                Check(SetKeyboardState(keys), "Cannot set the private Ctrl modifier");
                if (GetKeyState(Ctrl) >= 0) throw new InvalidOperationException("Ctrl was not set");
                Key(Ctrl, 0x1d, true);
                ctrlDown = true;
                Key(E, 0x12, true);
                eDown = true;
                // GPUI handles posted keys in its message loop. A synchronous
                // WM_NULL could overtake them. Wait for the command's own
                // synchronous acknowledgment before releasing the modifier.
                var timer = Stopwatch.StartNew();
                do {
                    var lines = read(events);
                    for (int i = offset; i < lines.Length; ++i)
                        if (lines[i].EndsWith("\ttab-tool-check", StringComparison.Ordinal)) return;
                    Thread.Sleep(15);
                } while (timer.ElapsedMilliseconds < 5000 && !child.HasExited);
                throw new TimeoutException("The private Ctrl+E did not reach the tab tool check");
            } finally {
                try {
                    if (eDown) Key(E, 0x12, false);
                } finally {
                    try { Check(SetKeyboardState(saved), "Cannot restore the private keyboard state"); }
                    finally { if (ctrlDown) Key(Ctrl, 0x1d, false); }
                }
            }
        }

        Exception failure = null;
        // Only this new, short-lived thread joins the hidden desktop. It owns
        // no windows, never activates the desktop and exits after detaching.
        var worker = new Thread(() => {
            try {
                Check(SetThreadDesktop(desktop), "Cannot join the probe desktop");
                uint current = GetCurrentThreadId();
                if (PrivateName(GetThreadDesktop(current)) != expected || Owner() != target)
                    throw new InvalidOperationException("Mismatched private input queues");
                PeekMessage(out _, IntPtr.Zero, 0, 0, 0 /* PM_NOREMOVE */);
                Check(AttachThreadInput(current, target, true), "Cannot attach the private input queue");
                try { Chord(); }
                finally { Check(AttachThreadInput(current, target, false), "Cannot detach the private input queue"); }
            } catch (Exception e) { failure = e; }
        });
        worker.Start();
        worker.Join();
        if (failure != null) throw new InvalidOperationException("Private Ctrl+E failed: " + failure.Message, failure);
    }
}
'@
}

function Invoke-SgExplorerShortcut {
    param(
        [Parameter(Mandatory)] [RevGroveProbe] $Probe,
        [Parameter(Mandatory)] [string] $Events
    )
    if (!$Probe.Child -or !$Probe.OwnsWindow()) { throw 'Observe the private test window first.' }
    if (![IO.Path]::IsPathFullyQualified($Events) -or ![IO.File]::Exists($Events)) {
        throw 'Pass the existing REVGROVE_TIMINGS file of this test run.'
    }
    # The event only confirms keyboard handling. Separately verify the actual
    # folder shown by Explorer using Wait-SgExplorerResult.
    [SgExplorerShortcut]::Invoke($Probe, $Events)
}
