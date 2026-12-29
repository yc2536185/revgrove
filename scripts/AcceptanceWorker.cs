using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

// A random, per-attempt job name lets recovery check for living descendants.
// Only the runner owns the job's control handle.
// The worker must pass the stdin gate in acceptance-child.ps1 before it can
// create a desktop, run a fixture or launch grandchildren. No inherited
// breakaway flag, PID lookup, global process enumeration or name-based kill.
public sealed class RevGroveAcceptanceWorker : IDisposable {
    public static string SourceSha256 { get; set; }

    [StructLayout(LayoutKind.Sequential)]
    struct Limits {
        public long ProcessTime, JobTime;
        public uint Flags;
        public UIntPtr MinWorkingSet, MaxWorkingSet;
        public uint ActiveLimit;
        public UIntPtr Affinity;
        public uint PriorityClass, SchedulingClass;
        public ulong ReadOperations, WriteOperations, OtherOperations, ReadBytes, WriteBytes, OtherBytes;
        public UIntPtr ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Accounting {
        public long UserTime, KernelTime, PeriodUserTime, PeriodKernelTime;
        public uint PageFaults, TotalProcesses, ActiveProcesses, TerminatedProcesses;
    }
    [DllImport("kernel32", SetLastError=true, CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern SafeFileHandle CreateJobObjectW(IntPtr attributes, string name);
    [DllImport("kernel32", SetLastError=true, CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern SafeFileHandle OpenJobObjectW(uint access, bool inherit, string name);
    [DllImport("kernel32", SetLastError=true)]
    static extern bool SetInformationJobObject(SafeFileHandle job, int kind, ref Limits limits, int size);
    [DllImport("kernel32", SetLastError=true)]
    static extern bool QueryInformationJobObject(SafeFileHandle job, int kind, out Accounting accounting, int size, IntPtr written);
    [DllImport("kernel32", SetLastError=true)]
    static extern bool AssignProcessToJobObject(SafeFileHandle job, SafeProcessHandle process);
    [DllImport("kernel32", SetLastError=true)]
    static extern bool TerminateJobObject(SafeFileHandle job, uint exitCode);

    // A descendant can keep a pipe open indefinitely after pwsh exits.
    // Read only available bytes on the scheduler thread (the sole reader).
    // This preserves partial output without waiting for EOF, leaving a
    // blocked ReadToEnd task, or decoding across a partial UTF-8 sequence.
    sealed class Capture {
        [DllImport("kernel32", SetLastError=true)]
        static extern bool PeekNamedPipe(SafeFileHandle pipe, IntPtr data, int size, IntPtr read,
                                         out uint available, IntPtr left);
        [DllImport("kernel32", SetLastError=true)]
        static extern bool ReadFile(SafeFileHandle pipe, [Out] byte[] data, int size, out int read, IntPtr overlapped);

        readonly SafeFileHandle pipe;
        readonly MemoryStream bytes = new MemoryStream();
        readonly byte[] block = new byte[8192];
        public bool Closed { get; private set; }

        public Capture(StreamReader reader) {
            pipe = ((FileStream)reader.BaseStream).SafeFileHandle;
        }
        public void Poll() {
            // Limit a noisy stream's work per turn so other cases and the
            // error stream continue to make progress.
            for (int remaining = 256 * 1024; !Closed && remaining > 0;) {
                if (!PeekNamedPipe(pipe, IntPtr.Zero, 0, IntPtr.Zero, out uint count, IntPtr.Zero)) {
                    PipeEnded();
                    return;
                }
                if (count == 0) return;
                int size = (int)Math.Min(count, (uint)block.Length);
                if (!ReadFile(pipe, block, size, out int read, IntPtr.Zero)) {
                    PipeEnded();
                    return;
                }
                if (read == 0) return;
                bytes.Write(block, 0, read);
                remaining -= read;
            }
        }
        void PipeEnded() {
            int code = Marshal.GetLastWin32Error();
            if (code != 109 && code != 233) throw new Win32Exception(code);
            Closed = true;
        }
        public string Text() => Encoding.UTF8.GetString(bytes.GetBuffer(), 0, (int)bytes.Length);
    }

    const uint KillOnJobClose = 0x2000;
    const int ExtendedLimitInformation = 9, BasicAccountingInformation = 1;
    const int DrainSeconds = 30, CleanupSeconds = 5;
    readonly Process process = new Process();
    SafeFileHandle job;
    Capture output, errors;
    Stopwatch drain;
    int? workerExit;
    bool started, assigned, finished, disposed;
    public string Failure { get; private set; } = "";
    public bool HasFailed => (workerExit.HasValue && workerExit.Value != 0) || Failure.Length != 0;

    public bool Assigned => assigned;
    public bool Drained { get; private set; }
    public uint TotalProcesses { get; private set; }
    public uint ActiveAtExit { get; private set; }
    public int ProcessId => process.Id;
    public int StartMilliseconds { get; private set; }
    public int DrainMilliseconds => (int)(drain?.ElapsedMilliseconds ?? 0);
    static string JobName(string id) => @"Local\RevGrove.Validation." + Guid.ParseExact(id,"N").ToString("N");

    public static bool HasResidualJob(string id) {
        using var handle=OpenJobObjectW(4,false,JobName(id)); // JOB_OBJECT_QUERY
        if (handle.IsInvalid) {
            int error=Marshal.GetLastWin32Error();
            if (error==2) return false;
            throw new Win32Exception(error, "Cannot check acceptance job");
        }
        if (!QueryInformationJobObject(handle,BasicAccountingInformation,out var state,
                                        Marshal.SizeOf<Accounting>(),IntPtr.Zero))
            throw new Win32Exception();
        return state.ActiveProcesses != 0;
    }
    public void Start(ProcessStartInfo info, string id) {
        var watch=Stopwatch.StartNew();
        if (job != null || disposed) throw new InvalidOperationException("Worker already used");
        job = CreateJobObjectW(IntPtr.Zero, JobName(id));
        if (Marshal.GetLastWin32Error()==183) throw new InvalidOperationException("Duplicate acceptance job");
        if (job.IsInvalid) throw new Win32Exception();
        var limits = new Limits { Flags = KillOnJobClose };
        if (!SetInformationJobObject(job, ExtendedLimitInformation, ref limits, Marshal.SizeOf<Limits>()))
            throw new Win32Exception();
        info.RedirectStandardInput = true;
        info.StandardInputEncoding = new UTF8Encoding(false);
        process.StartInfo = info;
        started = process.Start();
        if (!started) throw new InvalidOperationException("Could not start acceptance worker");
        if (!AssignProcessToJobObject(job, process.SafeHandle))
            throw new Win32Exception(Marshal.GetLastWin32Error(), "Could not isolate acceptance worker in a Windows job");
        assigned = true;
        output = new Capture(process.StandardOutput);
        errors = new Capture(process.StandardError);
        StartMilliseconds=checked((int)watch.ElapsedMilliseconds);
    }

    public void Admit() {
        if (!assigned || disposed || finished) throw new InvalidOperationException("Worker not isolated");
        process.StandardInput.WriteLine("revgrove-acceptance-start");
        process.StandardInput.Close();
    }

    // Use methods for fallible calls. PowerShell may silently treat
    // exceptions from .NET property getters as missing values.
    public bool IsReady() {
        if (finished) return true;
        try { return PollWorker(); }
        catch (Win32Exception e) when (Failure.Length != 0) {
            // A secondary cleanup error must not discard the original
            // timeout, raw exit code, or bytes already collected.
            Failure += $". Cleanup incomplete: Win32 error {e.NativeErrorCode}";
            job.Dispose();
            return finished = true;
        }
    }
    bool PollWorker() {
        output.Poll();
        errors.Poll();
        if (!process.WaitForExit(0)) return false;
        workerExit ??= process.ExitCode;
        // An inherited pipe may remain open after pwsh exits. Do not
        // block the scheduler or accept a case with live descendants.
        drain ??= Stopwatch.StartNew();
        if (!QueryInformationJobObject(job, BasicAccountingInformation, out var state,
                                        Marshal.SizeOf<Accounting>(), IntPtr.Zero))
            throw new Win32Exception();
        TotalProcesses=state.TotalProcesses;
        ActiveAtExit=state.ActiveProcesses;
        if (state.ActiveProcesses == 0 && output.Closed && errors.Closed) {
            Drained=true;
            return finished = true;
        }
        if (Failure.Length == 0 && drain.Elapsed.TotalSeconds >= DrainSeconds) {
            Failure = $"Acceptance worker exited with active descendants or open output pipes after {DrainSeconds}s: "
                + DrainState(state);
            // Kill only this case's unnamed job. Keep draining buffered bytes
            // and checking the process count while other cases can still run.
            if (!TerminateJobObject(job, 1))
                Failure += $". TerminateJobObject failed with Win32 error {Marshal.GetLastWin32Error()}";
            drain.Restart();
        } else if (Failure.Length != 0 && drain.Elapsed.TotalSeconds >= CleanupSeconds) {
            Failure += $". Cleanup still incomplete after {CleanupSeconds}s: " + DrainState(state)
                + ". Closing job and pipes; captured output may be incomplete";
            job.Dispose(); // KILL_ON_JOB_CLOSE, even if explicit termination failed.
            return finished = true;
        }
        return false;
    }
    string DrainState(Accounting state) =>
        $"active={state.ActiveProcesses}, stdout={(output.Closed ? "closed" : "open")}, stderr={(errors.Closed ? "closed" : "open")}";
    public int GetExitCode() => workerExit.Value;
    public string ReadLog() => output.Text() + errors.Text();

    public void Dispose() {
        if (disposed) return;
        disposed = true;
        try {
            if (assigned && !finished) TerminateJobObject(job, 1);
            // Before assignment pwsh is still at the stdin gate.
            if (!assigned && started && !process.WaitForExit(0)) process.Kill();
        } finally {
            job?.Dispose();
            try {
                if (started && !finished) process.WaitForExit(30000);
                if (output != null) process.StandardOutput.Dispose();
                if (errors != null) process.StandardError.Dispose();
            } finally { process.Dispose(); }
        }
    }
}
