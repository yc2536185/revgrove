using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

public sealed class RevGroveProbe : IDisposable {
    // Poll files without preventing Rust from appending an event or replacing
    // a layout file. The line view ignores any incomplete final record.
    public static string ReadShared(string path) {
        using var file = new System.IO.FileStream(path, System.IO.FileMode.Open,
            System.IO.FileAccess.Read, System.IO.FileShare.ReadWrite | System.IO.FileShare.Delete);
        using var reader = new System.IO.StreamReader(file, Encoding.UTF8);
        return reader.ReadToEnd();
    }
    public static string[] ReadRecords(string path) {
        var text = ReadShared(path);
        int end = text.LastIndexOf('\n');
        if (end < 0) return Array.Empty<string>();
        return text.Substring(0, end).Split('\n').Select(line => line.TrimEnd('\r')).ToArray();
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct Startup {
        public int size;
        public string reserved, desktop, title;
        public int x, y, width, height, cols, rows, fill, flags;
        public short show, reserve;
        public IntPtr data, input, output, error;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Info { public IntPtr process, thread; public int pid, tid; }
    [StructLayout(LayoutKind.Sequential)]
    struct Rect { public int left, top, right, bottom; }
    delegate bool Callback(IntPtr hwnd, IntPtr param);

    [DllImport("user32", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr CreateDesktop(string name, IntPtr device, IntPtr mode, int flags, int access, IntPtr security);
    [DllImport("user32")] static extern bool CloseDesktop(IntPtr desk);
    [DllImport("user32")] static extern bool EnumDesktopWindows(IntPtr desk, Callback cb, IntPtr param);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32")] static extern IntPtr GetWindow(IntPtr hwnd, int cmd);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32", CharSet=CharSet.Unicode)]
    static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int length);
    [DllImport("user32", CharSet=CharSet.Unicode, SetLastError=true)] static extern bool PostMessage(IntPtr hwnd, int msg, IntPtr w, IntPtr l);
    [DllImport("kernel32")] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32", SetLastError=true)] static extern bool GetExitCodeProcess(SafeProcessHandle process, out int code);
    [DllImport("kernel32", SetLastError=true)] static extern uint WaitForSingleObject(SafeProcessHandle handle, uint timeoutMs);
    [DllImport("kernel32", SetLastError=true)] static extern bool GetProcessTimes(SafeProcessHandle process,
        out long creation, out long exit, out long kernel, out long user);
    [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool CreateProcess(string exe, StringBuilder cmd, IntPtr ps, IntPtr ts, bool inherit,
        int flags, byte[] env, string cwd, ref Startup si, out Info info);

    IntPtr desktop, hwnd;
    string repoName;
    public Process Child { get; private set; }
    public DateTime UtcStart { get; private set; }
    public Stopwatch Clock { get; } = new Stopwatch();
    public double? WindowMs, RepoTitleMs;
    public string Title;
    // Keep layout and event evidence in the fixture directory. The text
    // returned to the parent contains no tab title, typed text or path.
    public string Diagnostics(string stage, string layout) {
        bool owned=Child!=null && !Child.HasExited && OwnsWindow();
        string context="none";
        try {
            var folder=Path.GetDirectoryName(layout);
            var records=new System.Collections.Generic.List<string>();
            foreach (var name in new[]{"events.tsv","timing.tsv"}) {
                string file=Path.Combine(folder,name);
                if (!File.Exists(file))continue;
                foreach(var item in ReadRecords(file).TakeLast(6)) {
                    var parts=item.Split('\t');
                    if(parts.Length<2)continue;
                    string token=parts[1].Split(' ','=')[0];
                    if(System.Text.RegularExpressions.Regex.IsMatch(token,"^[A-Za-z0-9-]{1,48}$"))records.Add(token);
                }
            }
            var bounds=File.Exists(layout)?ReadShared(layout):"";
            context="layout="+Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(
                Encoding.UTF8.GetBytes(bounds)))+" events="+string.Join(",",records);
            if(bounds.Length!=0)File.WriteAllText(Path.Combine(folder,"last-frame-"+Guid.NewGuid().ToString("N")+".json"),bounds);
        } catch(IOException error) {context="io="+(error.HResult&0xffff);}
          catch(UnauthorizedAccessException){context="layout-denied";}
        return $"stage={stage} owned={owned} pid={Child?.Id} elapsedMs={Clock.ElapsedMilliseconds} {context}";
    }
    public bool Forced;
    readonly object closeGate = new object();
    CloseResult measured;
    bool disposed, manualClosePosted;

    public void Start(ProcessStartInfo settings, string repo) => Start(settings, repo, false);
    public void Start(ProcessStartInfo settings, string repo, bool readOnly) =>
        StartWindow(settings, repo, readOnly, null);

    // Only literal fixture object IDs. Never forward arbitrary test commands
    // or ProcessStartInfo.Arguments through the private desktop probe.
    public void StartSnapshot(ProcessStartInfo settings, string repo, string[] ids, bool mismatched) {
        if (ids == null || ids.Length < 1 || ids.Length > 3 ||
            ids.Any(id => String.IsNullOrEmpty(id) || (id.Length != 40 && id.Length != 64)
                || !id.All(Uri.IsHexDigit)) || String.IsNullOrEmpty(repo) || repo.Contains('"'))
            throw new ArgumentException("Expected one to three full IDs and one fixture path");
        var option = ids.Length == 1 ? "--view-commit" : ids.Length == 2 ? "--view-compare" : "--view-base";
        var stamp = mismatched ? " --view-checkout " + new String('0',145) : "";
        StartWindow(settings,repo,false,option + " " + String.Join(" ",ids) + stamp + " --");
    }

    // Replay only the fixed options of an independent checkout. The caller
    // supplies its own fixture path, never a child's raw command line.
    public void StartDetached(ProcessStartInfo settings, string repo, bool readOnly, string stamp) {
        if (!System.IO.Path.IsPathFullyQualified(repo) || repo.Contains('"')
            || (!String.IsNullOrEmpty(stamp) && (stamp.Length != 145
                || (stamp[0] != '0' && stamp[0] != '1') || !stamp.All(Uri.IsHexDigit))))
            throw new ArgumentException("Expected a fixture path and an optional checkout identity");
        var flags = "--new-window" + (readOnly ? " --read-only" : "");
        if (!String.IsNullOrEmpty(stamp)) flags += " --companion-checkout " + stamp;
        StartWindow(settings, repo, false, flags + " --");
    }

    void StartWindow(ProcessStartInfo settings, string repo, bool readOnly, string view) {
        if (disposed || measured != null || Child != null || desktop != IntPtr.Zero)
            throw new InvalidOperationException("This private window probe has already been used");
        string name = "SGBench" + Guid.NewGuid().ToString("N");
        desktop = CreateDesktop(name, IntPtr.Zero, IntPtr.Zero, 0, 0xc3, IntPtr.Zero);
        if (desktop == IntPtr.Zero) throw new Win32Exception();
        var si = new Startup { size = Marshal.SizeOf<Startup>(), desktop = name };
        // Older test binaries use SG_*. Never inherit a caller's old profile:
        // pass only the private test profile and traces prepared by this run.
        foreach (var legacyKey in settings.Environment.Keys.Where(k => k.StartsWith("SG_", StringComparison.OrdinalIgnoreCase)).ToArray())
            settings.Environment.Remove(legacyKey);
        foreach (var key in new[] { "DATA_DIR", "UI_LAYOUT", "TIMINGS", "SCROLL_TRACE", "HISTORY_TRACE", "DIAGNOSTICS_DIR" })
            if (settings.Environment.TryGetValue("REVGROVE_" + key, out var value))
                settings.Environment["SG_" + key] = value;
        // The runner allocates a distinct, already existing log for each
        // attempt. Do not overwrite the profile or program configuration.
        string trace=Environment.GetEnvironmentVariable("REVGROVE_PROCESS_TRACE");
        if(!string.IsNullOrEmpty(trace) && System.IO.File.Exists(trace))
            settings.Environment["REVGROVE_PROCESS_TRACE"]=trace;
        var vars = settings.Environment.OrderBy(p => p.Key, StringComparer.OrdinalIgnoreCase)
            .Select(p => p.Key + "=" + p.Value);
        byte[] env = Encoding.Unicode.GetBytes(String.Join("\0", vars) + "\0\0");
        string exe = settings.FileName;
        var cmd = new StringBuilder("\"" + exe + "\"");
        if (readOnly) cmd.Append(" --read-only");
        if (view != null) cmd.Append(" ").Append(view);
        if (!string.IsNullOrEmpty(repo))
            cmd.Append(" \"").Append(repo).Append('\"');
        repoName = System.IO.Path.GetFileName(repo);
        // CREATE_NO_WINDOW (for console binaries) | CREATE_UNICODE_ENVIRONMENT
        UtcStart = DateTime.UtcNow;
        Clock.Start();
        if (!CreateProcess(exe, cmd, IntPtr.Zero, IntPtr.Zero, false, 0x08000400,
                           env, settings.WorkingDirectory, ref si, out var info))
            throw new Win32Exception();
        try { Child = Process.GetProcessById(info.pid); _ = Child.Handle; }
        finally { CloseHandle(info.thread); CloseHandle(info.process); }
    }

    bool FindWindow(IntPtr w, IntPtr ignored) {
        GetWindowThreadProcessId(w, out var pid);
        if (pid != Child.Id || !IsWindowVisible(w) || GetWindow(w, 4) != IntPtr.Zero) return true;
        if (!GetWindowRect(w, out var r) || r.right-r.left < 320 || r.bottom-r.top < 240) return true;
        hwnd = w;
        WindowMs = Clock.Elapsed.TotalMilliseconds;
        return false;
    }

    public void Observe() {
        Child.Refresh();
        if (Child.HasExited) throw new Exception("Child exited early with code " + Child.ExitCode);
        if (hwnd == IntPtr.Zero) EnumDesktopWindows(desktop, FindWindow, IntPtr.Zero);
        if (hwnd == IntPtr.Zero) return;
        var title = new StringBuilder(512);
        GetWindowText(hwnd, title, title.Capacity);
        Title = title.ToString();
        if (!RepoTitleMs.HasValue && Title.Contains(repoName)) RepoTitleMs = Clock.Elapsed.TotalMilliseconds;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct Point { public int x, y; }
    [DllImport("user32")] static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32")] static extern bool ClientToScreen(IntPtr hwnd, ref Point point);
    [DllImport("user32")] static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32", EntryPoint="SendMessageTimeoutW", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr SendMessageTimeout(IntPtr hwnd, int message, IntPtr w, IntPtr l,
        int options, int timeoutMs, out IntPtr result);

    // Use device coordinates for this thread only. No physical cursor movement.
    public IntPtr WheelTarget(bool patch) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4)); // Per-monitor v2
        try {
            if (!GetClientRect(hwnd, out var r)) throw new Exception("No client area");
            double scale = GetDpiForWindow(hwnd) / 96.0;
            var point = new Point {
                x = (int)(r.right * (patch ? .65 : .60)),
                y = patch ? r.bottom - (int)(110 * scale) : (int)(170 * scale)
            };
            if (!ClientToScreen(hwnd, ref point)) throw new Exception("No screen coordinates");
            return new IntPtr((point.x & 65535) | (point.y << 16));
        } finally {
            if (old != IntPtr.Zero) SetThreadDpiAwarenessContext(old);
        }
    }

    public double PixelScale() {
        if (!OwnsWindow()) throw new InvalidOperationException("Test window is gone");
        return GetDpiForWindow(hwnd) / 96.0;
    }

    // Compare live GPUI layout anchors to the actual client, not a requested
    // outer window size. The client and Pointer must share the same DPI context.
    public double[] ClientSizeDips() {
        if (!OwnsWindow()) throw new InvalidOperationException("Test window is gone");
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            if (!GetClientRect(hwnd, out var r)) throw new Win32Exception(Marshal.GetLastWin32Error());
            double scale = GetDpiForWindow(hwnd) / 96.0;
            if (scale <= 0) throw new InvalidOperationException("Window DPI unavailable");
            return new double[] { (r.right - r.left)/scale, (r.bottom - r.top)/scale };
        } finally { if (old != IntPtr.Zero) SetThreadDpiAwarenessContext(old); }
    }

    IntPtr WheelPoint(int x, int y) {
        if (!OwnsWindow()) throw new InvalidOperationException("Test window is gone");
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            if (!GetClientRect(hwnd, out var r)) throw new Exception("No client area");
            double scale = GetDpiForWindow(hwnd) / 96.0;
            var point = new Point { x = (int)Math.Round(x * scale), y = (int)Math.Round(y * scale) };
            if (point.x < 0 || point.y < 0 || point.x >= r.right || point.y >= r.bottom)
                throw new ArgumentOutOfRangeException("Test point is clipped");
            if (!ClientToScreen(hwnd, ref point)) throw new Exception("No screen coordinates");
            return new IntPtr((point.x & 65535) | (point.y << 16));
        } finally {
            if (old != IntPtr.Zero) SetThreadDpiAwarenessContext(old);
        }
    }

    [DllImport("user32", ExactSpelling=true, SetLastError=true)]
    static extern bool SystemParametersInfoW(uint action, uint param, out uint value, uint flags);
    public static uint HorizontalWheelCharacters() {
        if (!SystemParametersInfoW(0x006C, 0, out uint value, 0)) // SPI_GETWHEELSCROLLCHARS
            throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot read the horizontal wheel setting");
        return value;
    }

    // WM_MOUSEHWHEEL uses signed raw units so a test can split one 120-unit
    // notch. Keep the existing vertical APIs in whole notches.
    public double HorizontalWheelAt(int x, int y, int units) {
        if (units == 0 || units < short.MinValue || units > short.MaxValue)
            throw new ArgumentOutOfRangeException(nameof(units));
        return SendWheel(WheelPoint(x, y), units, true);
    }
    public double WheelAt(int x, int y, int notches) => Wheel(WheelPoint(x, y), notches);
    public double Wheel(IntPtr point, int notches) => SendWheel(point, 120 * notches, false);

    // Synchronous HWND message round trip. This does not measure frame time.
    double SendWheel(IntPtr point, int units, bool horizontal) {
        GetWindowThreadProcessId(hwnd, out var pid);
        if (hwnd == IntPtr.Zero || Child.HasExited || pid != Child.Id) throw new Exception("Benchmark window closed");
        var delta = new IntPtr(units << 16);
        int message = horizontal ? 0x020E : 0x020A;
        // WheelTarget produced physical screen coordinates. Dispatch in the
        // same context or Windows can scale them again on a high-DPI display.
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4)); // Per-monitor v2
        try {
            long started = Stopwatch.GetTimestamp();
            var ok = SendMessageTimeout(hwnd, message, delta, point, 0x23, 1000, out var result);
            if (ok == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error(),
                horizontal ? "WM_MOUSEHWHEEL failed or timed out" : "WM_MOUSEWHEEL failed or timed out");
            // GPUI Windows returns 1 if the scroll was left unhandled.
            if (horizontal && result != IntPtr.Zero) throw new InvalidOperationException("WM_MOUSEHWHEEL was not consumed");
            return (Stopwatch.GetTimestamp() - started) * 1000.0 / Stopwatch.Frequency;
        } finally {
            if (old != IntPtr.Zero) SetThreadDpiAwarenessContext(old);
        }
    }

    // Test input never targets the global desktop. Each message is directed
    // to the top level window of the child we own on the hidden desktop.
    private void Dispatch(int msg, int value, int extra) {
        GetWindowThreadProcessId(hwnd, out var pid);
        if (hwnd == IntPtr.Zero || Child.HasExited || pid != Child.Id)
            throw new InvalidOperationException("Test window is gone");
        if (SendMessageTimeout(hwnd, msg, new IntPtr(value), new IntPtr(extra), 0x23, 5000, out _) == IntPtr.Zero)
            throw new Win32Exception(Marshal.GetLastWin32Error(), $"Test message 0x{msg:X} failed ({Marshal.GetLastWin32Error()})");
    }

    public void Pointer(int message, int x, int y, int buttons) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            if (!GetClientRect(hwnd, out var r)) throw new Exception("No client area");
            double scale=GetDpiForWindow(hwnd)/96.0;
            int left=(int)Math.Round(x*scale), top=(int)Math.Round(y*scale);
            if (left < 0 || top < 0 || left >= r.right || top >= r.bottom) throw new ArgumentOutOfRangeException("Test point is clipped");
            Dispatch(message,buttons,left | (top << 16));
        } finally { if(old!=IntPtr.Zero) SetThreadDpiAwarenessContext(old); }
    }

    // Modifier-sensitive input only. Attach a throwaway thread to our
    // *private* desktop/owner, never to the caller's or foreground queue.
    [StructLayout(LayoutKind.Sequential)]
    struct GuiState {
        public int size, flags;
        public IntPtr active, focus, capture, menu, move, caret;
        public Rect position;
    }
    [DllImport("kernel32")] static extern uint GetCurrentThreadId();
    [DllImport("user32")] static extern bool GetGUIThreadInfo(uint thread, ref GuiState state);
    [DllImport("user32")] static extern IntPtr GetThreadDesktop(uint thread);
    [DllImport("user32", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool GetUserObjectInformation(IntPtr obj, int index, StringBuilder text, int size, out int needed);
    [DllImport("user32", SetLastError=true)] static extern bool SetThreadDesktop(IntPtr desktop);
    [DllImport("user32", SetLastError=true)] static extern bool GetKeyboardState([Out] byte[] keys);
    [DllImport("user32", SetLastError=true)] static extern bool SetKeyboardState(byte[] keys);
    [DllImport("user32", SetLastError=true)] static extern bool AttachThreadInput(uint from, uint to, bool attach);
    [DllImport("user32")] static extern short GetKeyState(int key);

    static string PrivateDesktopName(IntPtr handle) {
        var s = new StringBuilder(96);
        if (handle == IntPtr.Zero || !GetUserObjectInformation(handle, 2, s, s.Capacity * 2, out _))
            throw new InvalidOperationException("Missing private desktop");
        string name = s.ToString();
        if (!name.StartsWith("SGBench", StringComparison.Ordinal) || name.Length != 39 ||
            !Guid.TryParseExact(name.Substring(7),"N",out _))
            throw new InvalidOperationException("Not an acceptance desktop");
        return name;
    }
    uint CheckedThread(string name, bool focus=false) {
        uint thread = GetWindowThreadProcessId(hwnd, out int pid);
        // A GUI thread in another process need not expose a usable desktop
        // handle. Check membership through our own retained HDESK instead.
        bool found=false;
        EnumDesktopWindows(desktop,(w,_)=>{found|=w==hwnd;return !found;},IntPtr.Zero);
        if (!found || thread == 0 || Child == null || Child.HasExited || pid != Child.Id ||
            PrivateDesktopName(desktop) != name || !IsWindowVisible(hwnd))
            throw new InvalidOperationException("Private window owner changed");
        if (!focus) return thread;
        var state = new GuiState { size=Marshal.SizeOf<GuiState>() };
        if (!GetGUIThreadInfo(thread, ref state) ||
            (state.focus != IntPtr.Zero && state.focus != hwnd) ||
            (state.active != IntPtr.Zero && state.active != hwnd))
            throw new InvalidOperationException("Unexpected private window focus");
        return thread;
    }
    void InPrivateQueue(bool shift, Action deliver) {
        string expected=PrivateDesktopName(desktop);
        uint target=CheckedThread(expected);
        Exception failure=null;
        var worker = new System.Threading.Thread(() => {
            try {
                if (!SetThreadDesktop(desktop)) throw new Win32Exception();
                uint current=GetCurrentThreadId();
                if (PrivateDesktopName(GetThreadDesktop(current)) != expected ||
                    CheckedThread(expected) != target)
                    throw new InvalidOperationException("Desktop changed");
                // Create this thread's input queue before attaching it.
                GetKeyState(0x10);
                if (!AttachThreadInput(current, target, true)) throw new Win32Exception();
                try {
                    var saved=new byte[256];
                    if (!GetKeyboardState(saved)) throw new Win32Exception();
                    var keys=(byte[])saved.Clone();
                    int[] modifiers={16,17,18,91,92,160,161,162,163,164,165};
                    foreach(int k in modifiers) keys[k] &= 1;
                    if (shift) keys[16]=keys[160]=0x80;
                    try {
                        if (!SetKeyboardState(keys)) throw new Win32Exception();
                        foreach (int k in modifiers) if ((GetKeyState(k)<0) != ((keys[k]&128)!=0))
                            throw new InvalidOperationException("Modifier precondition failed");
                        if (CheckedThread(expected,true) != target) throw new InvalidOperationException("Stale input target");
                        deliver();
                    } finally {
                        if (!SetKeyboardState(saved)) throw new Win32Exception();
                        foreach(int k in modifiers) if ((GetKeyState(k)<0) != ((saved[k]&128)!=0))
                            throw new InvalidOperationException("Private modifier restoration failed");
                    }
                } finally { if (!AttachThreadInput(current,target,false)) throw new Win32Exception(); }
            } catch (Exception e) { failure=e; }
        });
        worker.Start();
        worker.Join();
        if(failure!=null)throw new InvalidOperationException("Private input failed: "+failure.Message,failure);
    }
    public void PlainClick(int x, int y, bool secondary) {
        InPrivateQueue(false, () => Click(x,y,secondary));
    }
    public void MarkKey(int key, bool shift, string file) {
        int scan=key switch {
            0x21=>0x49, 0x22=>0x51, 0x23=>0x4f, 0x24=>0x47, 0x28=>0x50,
            _=>throw new ArgumentOutOfRangeException(nameof(key))
        };
        InPrivateQueue(shift, () => {
            void Post(int vk, int code, bool down) {
                int flags=1 | (code<<16) | (vk==key ? 1<<24 : 0) | (down ? 0 : unchecked((int)0xc0000000));
                if (!OwnsWindow() || !PostMessage(hwnd,down ? 0x100 : 0x101,new IntPtr(vk), new IntPtr(flags)))
                    throw new Win32Exception();
            }
            int start=ReadRecords(file).Length;
            if (shift) Post(16,0x2a,true);
            try {
                Post(key,scan,true);
                try {
                    var clock=Stopwatch.StartNew();
                    while (clock.ElapsedMilliseconds < 6000 && !Child.HasExited) {
                        var lines=ReadRecords(file);
                        if (lines.Skip(start).Any(l=>l.Contains("\"event\":\"marked\""))) return;
                        System.Threading.Thread.Sleep(15);
                    }
                    throw new TimeoutException("No private marked event, VK "+key+" shift="+shift);
                } finally {Post(key,scan,false);}
            } finally {if(shift) Post(16,0x2a,false);}
        });
    }
    public void Click(int x, int y, bool secondary) {
        Pointer(0x200, x, y, 0);
        Pointer(secondary ? 0x204 : 0x201, x, y, secondary ? 2 : 1);
        Pointer(secondary ? 0x205 : 0x202, x, y, 0);
    }
    // Let GPUI count two complete clicks at the same physical point. Do
    // not look up the row again after the first click or send WM_*DBLCLK.
    public void DoubleClick(int x, int y) {
        Click(x, y, false);
        System.Threading.Thread.Sleep(50);
        Click(x, y, false);
    }
    public void Text(string text) {
        foreach (char ch in text) Dispatch(0x102, ch, 1);
    }
    public void Key(int key) {
        // GPUI handles WM_KEYDOWN in GetMessageW before DispatchMessageW.
        // SendMessage would bypass the command and IME routing path.
        if (!OwnsWindow() || !PostMessage(hwnd, 0x100, new IntPtr(key), new IntPtr(1))
            || !PostMessage(hwnd, 0x101, new IntPtr(key), new IntPtr(unchecked((int)0xc0000001))))
            throw new Win32Exception(Marshal.GetLastWin32Error(), "Posting a test key failed");
        System.Threading.Thread.Sleep(100);
    }
    [DllImport("user32", SetLastError=true)] static extern bool SetWindowPos(IntPtr hwnd, IntPtr after,
        int x, int y, int width, int height, uint flags);
    public void Resize(int width, int height) {
        GetWindowThreadProcessId(hwnd, out var pid);
        if (Child.HasExited || pid != Child.Id) throw new Exception("Test window closed");
        if(!SetWindowPos(hwnd,IntPtr.Zero,0,0,width,height,0x0016))
            throw new Win32Exception(Marshal.GetLastWin32Error());
    }

    // The application can open a second, detached checkout window. Observe
    // only this test's private desktop and the exact copied program. Do not
    // search the user's desktop or send input to arbitrary windows.
    public RevGroveProbe AttachCompanion(string checkout, string mode) {
        if (desktop == IntPtr.Zero || !OwnsWindow()) throw new InvalidOperationException("No private owner");
        string expectedExe = Child.MainModule.FileName;
        IntPtr target = IntPtr.Zero;
        int targetId = -1;
        EnumDesktopWindows(desktop, (w, _) => {
            GetWindowThreadProcessId(w, out var pid);
            if (pid == Child.Id || !IsWindowVisible(w) || GetWindow(w, 4) != IntPtr.Zero) return true;
            var title = new StringBuilder(1024);
            GetWindowText(w, title, title.Capacity);
            string label = title.ToString();
            if (!label.Contains("RevGrove") ||
                (!String.IsNullOrEmpty(checkout) && !label.StartsWith(checkout + " ", StringComparison.Ordinal)) ||
                !label.EndsWith(mode, StringComparison.Ordinal)) return true;
            target = w;
            targetId = pid;
            return false;
        }, IntPtr.Zero);
        if (target == IntPtr.Zero) return null;
        var process = Process.GetProcessById(targetId);
        try {
            _ = process.Handle; // retain the process handle through WM_CLOSE
            GetWindowThreadProcessId(target, out var current);
            if (current != targetId || !string.Equals(expectedExe, process.MainModule.FileName, StringComparison.OrdinalIgnoreCase)
                || process.StartTime.ToUniversalTime() < UtcStart.AddSeconds(-1))
                throw new InvalidOperationException("Unexpected companion");
            // The parent retains ownership of the private desktop handle.
            var attached = new RevGroveProbe { Child = process, hwnd = target, repoName = checkout ?? "" };
            attached.Clock.Start();
            return attached;
        } catch { process.Dispose(); throw; }
    }

    public bool CloseCompanion(string checkout, string mode) {
        using var attached = AttachCompanion(checkout, mode);
        if (attached == null) return false;
        var result = attached.CloseAndMeasure(false);
        if (!result.Passed) throw new InvalidOperationException(result.Failure);
        if (!result.Requested) throw new InvalidOperationException("Companion was not available for close");
        if (result.KernelWaitMs > 10000) throw new InvalidOperationException("Companion exceeded its ten second close budget");
        return true;
    }

    public bool OwnsWindow() {
        GetWindowThreadProcessId(hwnd, out var pid);
        return hwnd != IntPtr.Zero && !Child.HasExited && Child.Id == pid;
    }
    [DllImport("user32")] static extern bool IsIconic(IntPtr hWnd);
    public bool Minimized() => OwnsWindow() && IsIconic(hwnd);
    public bool Minimize() => OwnsWindow() && PostMessage(hwnd, 0x0112, new IntPtr(0xf020), IntPtr.Zero);
    public bool RequestClose() {
        lock (closeGate) {
            // Tests may explicitly exercise several close guards before the
            // final close. Dispose must not repeat a pending WM_CLOSE.
            if (disposed || measured != null || Child == null || !OwnsWindow()) return false;
            return manualClosePosted = PostMessage(hwnd, 0x10, IntPtr.Zero, IntPtr.Zero);
        }
    }

    const int WindowBudget = 3000, CodeBudget = 8500, ProcessBudget = 30000;
    const uint WaitObject = 0, WaitTimeout = 258, WaitFailed = 0xffffffff;
    const int StillActive = 259;

    public sealed class CloseResult {
        public bool Requested { get; internal set; }
        public bool AlreadyClosing { get; internal set; }
        public bool WindowReleased { get; internal set; }
        public double? WindowMs { get; internal set; }
        public bool ExitCodeReady { get; internal set; }
        public double? ExitCodeMs { get; internal set; }
        public int? ExitCode { get; internal set; }
        public int? FinalExitCode { get; internal set; }
        public bool KernelSignaled { get; internal set; }
        public double? KernelWaitMs { get; internal set; }
        public uint? KernelResult { get; internal set; }
        public int? KernelError { get; internal set; }
        public double? KernelTailMs { get; internal set; }
        public DateTime? KernelExitUtc { get; internal set; }
        public bool ProcessCompleted => KernelSignaled;
        public double TotalMs { get; internal set; }
        public bool Forced { get; internal set; }
        public string Failure { get; private set; } = "";
        public bool Passed => Failure.Length == 0 && !Forced && WindowReleased && WindowMs <= WindowBudget
            && ExitCodeReady && ExitCodeMs <= CodeBudget && ExitCode == 0 && FinalExitCode == 0
            && KernelSignaled && KernelResult == WaitObject && KernelWaitMs <= ProcessBudget
            && KernelExitUtc.HasValue;

        internal void Fail(string reason) {
            if (Failure.Length == 0) Failure = reason;
        }
    }

    // Keep all observations on the original handle. In particular,
    // Process.HasExited may report the exit code well before the process
    // object signals. Reading Process.ExitTime early can cache a zero FILETIME.
    internal interface ICloseTarget {
        double ElapsedMs { get; }
        bool OwnsHwnd();
        bool PostClose();
        int Code();
        uint Wait(uint milliseconds, out int error);
        DateTime ExitUtc();
        bool Reclaim();
    }

    sealed class ChildTarget : ICloseTarget {
        readonly RevGroveProbe probe;
        readonly SafeProcessHandle handle;
        readonly int pid;
        readonly Stopwatch clock;
        public ChildTarget(RevGroveProbe source) {
            probe = source;
            handle = source.Child.SafeHandle;
            if (handle.IsClosed || handle.IsInvalid) throw new InvalidOperationException("Invalid private process handle");
            pid = source.Child.Id;
            clock = Stopwatch.StartNew();
        }
        public double ElapsedMs => clock.Elapsed.TotalMilliseconds;
        public bool OwnsHwnd() => probe.hwnd != IntPtr.Zero
            && GetWindowThreadProcessId(probe.hwnd, out var current) != 0 && current == pid;
        public bool PostClose() => OwnsHwnd() && PostMessage(probe.hwnd, 0x10, IntPtr.Zero, IntPtr.Zero);
        public int Code() {
            if (!GetExitCodeProcess(handle, out var code)) throw new Win32Exception(Marshal.GetLastWin32Error());
            return code;
        }
        public uint Wait(uint milliseconds, out int error) {
            var result = WaitForSingleObject(handle, milliseconds);
            error = result == WaitFailed ? Marshal.GetLastWin32Error() : 0;
            return result;
        }
        public DateTime ExitUtc() {
            if (!GetProcessTimes(handle, out long created, out long exited, out _, out _))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            if (created <= 0 || exited < created) throw new InvalidOperationException("Invalid process exit FILETIME");
            return DateTime.FromFileTimeUtc(exited);
        }
        public bool Reclaim() {
            // Attached companions don't own a desktop. Never terminate one,
            // a reused PID, or a process whose exit code is already visible.
            if (probe.desktop == IntPtr.Zero || probe.Child.Id != pid
                || WaitForSingleObject(handle, 0) != WaitTimeout || Code() != StillActive) return false;
            probe.Child.Kill();
            probe.Forced = true;
            WaitForSingleObject(handle, 3000);
            return true;
        }
    }

    static void ObserveClose(ICloseTarget target, CloseResult result, bool signaled) {
        if (!result.WindowReleased && !target.OwnsHwnd()) {
            result.WindowReleased = true;
            result.WindowMs = target.ElapsedMs;
        }
        if (!result.ExitCodeReady || signaled) {
            int code = target.Code();
            // A signaled process can itself have returned 259. It must fail
            // like any other non-zero exit, not be treated as still running.
            if (!result.ExitCodeReady && (code != StillActive || signaled)) {
                result.ExitCodeReady = true;
                result.ExitCodeMs = target.ElapsedMs;
                result.ExitCode = code;
            }
            if (signaled) result.FinalExitCode = code;
        }
        double now = target.ElapsedMs;
        if (result.WindowMs > WindowBudget || (!result.WindowReleased && now >= WindowBudget))
            result.Fail("Private window did not close within three seconds");
        if (result.ExitCodeMs > CodeBudget || (!result.ExitCodeReady && now >= CodeBudget))
            result.Fail("No private process exit code within 8.5 seconds");
        if (result.ExitCodeReady && result.ExitCode != 0)
            result.Fail("Private process returned exit code " + result.ExitCode);
    }

    internal static void MeasureClose(ICloseTarget target, CloseResult result) {
        ObserveClose(target, result, false);
        if (!result.AlreadyClosing && !result.WindowReleased && !result.ExitCodeReady) {
            result.Requested = target.PostClose();
            if (!result.Requested && target.OwnsHwnd()) result.Fail("Could not request private window close");
        }
        // One monotonic clock. A missed stage fails permanently, even if a
        // later sample succeeds. Never conflate signal latency with code time.
        while (true) {
            double now = target.ElapsedMs;
            double deadline = ProcessBudget;
            if (!result.WindowReleased && now < WindowBudget) deadline = WindowBudget;
            else if (!result.ExitCodeReady && now < CodeBudget) deadline = CodeBudget;
            double slice = Math.Max(0, deadline - now);
            if (!result.WindowReleased || !result.ExitCodeReady) slice = Math.Min(slice, 15);
            uint state = target.Wait((uint)Math.Ceiling(slice), out int error);
            result.KernelResult = state;
            result.KernelWaitMs = target.ElapsedMs;
            if (state == WaitFailed) {
                result.KernelError = error;
                result.Fail("WaitForSingleObject failed with error " + error);
                break;
            }
            if (state == WaitObject) {
                result.KernelSignaled = true;
                ObserveClose(target, result, true);
                result.KernelTailMs = Math.Max(0, result.KernelWaitMs.Value - result.ExitCodeMs.Value);
                if (!result.WindowReleased) result.Fail("Window still belongs to the exited child");
                if (result.KernelWaitMs > ProcessBudget) result.Fail("Process signaled after 30 seconds");
                if (result.FinalExitCode != result.ExitCode || result.FinalExitCode != 0)
                    result.Fail("Final process exit code invalid or changed");
                result.KernelExitUtc = target.ExitUtc();
                break;
            }
            if (state != WaitTimeout) {
                result.Fail("Unexpected process wait result " + state);
                break;
            }
            ObserveClose(target, result, false);
            if (result.KernelWaitMs >= ProcessBudget) {
                result.Fail("Process object did not signal within 30 seconds");
                if (!result.ExitCodeReady) result.Forced = target.Reclaim();
                break;
            }
        }
    }

    // Pass true after an explicit quit action. Time starts here, not at an
    // earlier caller's WaitForExit. All retries return the original evidence.
    public CloseResult CloseAndMeasure(bool alreadyClosing) {
        lock (closeGate) {
            if (measured != null) return measured;
            measured = new CloseResult { AlreadyClosing = alreadyClosing, Forced = Forced };
            if (disposed || Child == null) {
                measured.Fail("Private process is unavailable");
                return measured;
            }
            ChildTarget target = null;
            try {
                target = new ChildTarget(this);
                MeasureClose(target, measured);
            } catch (Exception error) {
                measured.Fail(error.Message);
            }
            // Do not charge any post-failure reclamation wait to the budget.
            measured.TotalMs = measured.KernelResult == WaitTimeout && measured.KernelWaitMs >= ProcessBudget
                ? measured.KernelWaitMs.Value : target?.ElapsedMs ?? 0;
            measured.Forced |= Forced;
            if (measured.Forced) measured.Fail("Private process was forcibly terminated");
            return measured;
        }
    }

    public void Dispose() {
        lock (closeGate) {
            if (disposed) return;
            bool implicitClose = measured == null && Child != null;
            if (implicitClose) CloseAndMeasure(manualClosePosted);
            disposed = true;
            try { Child?.Dispose(); }
            catch (Exception error) { measured?.Fail(error.Message); }
            finally {
                if (desktop != IntPtr.Zero) CloseDesktop(desktop);
                desktop = IntPtr.Zero;
            }
            // Older scripts only inspect Forced. Report an unconfirmed exit
            // without pretending to have killed a process. Explicit callers
            // already have the original failure and must not receive it twice.
            if (implicitClose && !measured.Passed)
                throw new InvalidOperationException(measured.Failure);
        }
    }
}
