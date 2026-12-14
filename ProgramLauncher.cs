using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text.Json;
using System.Text;

static class ProgramLauncher
{
    public record Cpu(int Id, int Core, byte Efficiency);
    public record Request(string Path, string Priority, int[] Threads);

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetSystemCpuSetInformation([Out] byte[]? buffer, int length, out int size, nint process, uint flags);

    // Efficiency classes on Ryzen do not designate Intel P/E cores.
    public static bool HasHybridCores(Cpu[] cpus)
    {
        if (cpus.Select(c => c.Efficiency).Distinct().Count() < 2) return false;
        try
        {
            return Microsoft.Win32.Registry.GetValue(
                @"HKEY_LOCAL_MACHINE\HARDWARE\DESCRIPTION\System\CentralProcessor\0","VendorIdentifier",null) is "GenuineIntel";
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or System.Security.SecurityException) { return false; }
    }

    public static Cpu[] Topology()
    {
        GetSystemCpuSetInformation(null, 0, out int size, 0, 0);
        var data = new byte[size];
        if (!GetSystemCpuSetInformation(data, size, out size, 0, 0)) throw new Win32Exception();
        var cpus = new List<Cpu>();
        for (int pos = 0; pos < size;)
        {
            int length = BitConverter.ToInt32(data, pos);
            if (length < 20 || length > size - pos) throw new InvalidDataException();
            if (BitConverter.ToInt32(data, pos + 4) == 0)
            {
                // SYSTEM_CPU_SET_INFORMATION: group, logical index, core index, efficiency class.
                if (BitConverter.ToUInt16(data, pos + 12) != 0) return []; // multiple processor groups
                cpus.Add(new(data[pos + 14], data[pos + 15], data[pos + 18]));
            }
            pos += length;
        }
        return cpus.OrderBy(c => c.Id).ToArray();
    }

    public static nuint Mask(Cpu[] cpus, int[] threads)
    {
        if (threads.Length == 0 || threads.Distinct().Count() != threads.Length ||
            threads.Except(cpus.Select(c => c.Id)).Any())
            throw new ArgumentException("Проверьте выбор потоков.");
        if (threads.Length == cpus.Length) return 0; // leave affinity untouched
        nuint mask = 0;
        foreach (int id in threads)
        {
            if (id >= IntPtr.Size * 8) throw new NotSupportedException();
            mask |= (nuint)1 << id;
        }
        return mask;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct StartupInfo
    {
        public int Size;
        public nint Reserved, Desktop, Title;
        public uint X, Y, Width, Height, Columns, Rows, Fill, Flags;
        public ushort Show, ReservedSize;
        public nint ReservedData, Input, Output, Error;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct ProcessInfo { public nint Process, Thread; public uint Pid, Tid; }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CreateProcessW(string app, StringBuilder command, nint processAttributes, nint threadAttributes,
        bool inherit, uint flags, nint environment, string directory, ref StartupInfo startup, out ProcessInfo process);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool SetProcessAffinityMask(nint process, nuint mask);
    [StructLayout(LayoutKind.Sequential)]
    struct JobLimits
    {
        public long ProcessTime, JobTime;
        public uint Flags;
        public nuint MinWorkingSet, MaxWorkingSet;
        public uint ActiveProcesses;
        public nuint Affinity;
        public uint Priority, Scheduling;
        public ulong ReadOps, WriteOps, OtherOps, ReadBytes, WriteBytes, OtherBytes;
        public nuint ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
    }
    [DllImport("kernel32.dll", SetLastError = true)] static extern nint CreateJobObjectW(nint attributes, nint name);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool SetInformationJobObject(nint job, int type, ref JobLimits limits, uint size);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool AssignProcessToJobObject(nint job, nint process);
    [DllImport("kernel32.dll", SetLastError = true)] static extern uint ResumeThread(nint thread);
    [DllImport("kernel32.dll")] static extern bool TerminateProcess(nint process, uint code);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(nint handle);

    static void Restrict(nint process, nuint mask)
    {
        // Keep apps that reset their own affinity inside this set. Let child processes leave the job.
        var limits = new JobLimits { Flags = 0x10 | 0x1000, Affinity = mask }; // AFFINITY | SILENT_BREAKAWAY_OK
        var job = CreateJobObjectW(0, 0);
        if (job == 0) throw new Win32Exception();
        try
        {
            if (!SetInformationJobObject(job, 9, ref limits, (uint)Marshal.SizeOf<JobLimits>()) ||
                !AssignProcessToJobObject(job, process)) throw new Win32Exception();
            if (!SetProcessAffinityMask(process, mask)) throw new Win32Exception();
        }
        finally { CloseHandle(job); } // no KILL_ON_JOB_CLOSE; the limit survives with the process
    }

    public static void Start(Request request)
    {
        string path = request.Path;
        if (!Path.IsPathFullyQualified(path) || !path.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) || !File.Exists(path))
            throw new FileNotFoundException("Выберите существующий файл .exe.");
        var cpus = Topology();
        nuint mask = request.Threads.Length == 0 && cpus.Length == 0 ? 0 : Mask(cpus, request.Threads);
        uint priority = request.Priority switch
        {
            "default" => 0u,
            "idle" => (uint)ProcessPriorityClass.Idle,
            "below" => (uint)ProcessPriorityClass.BelowNormal,
            "normal" => (uint)ProcessPriorityClass.Normal,
            "above" => (uint)ProcessPriorityClass.AboveNormal,
            "high" => (uint)ProcessPriorityClass.High,
            _ => throw new ArgumentException("Неизвестный приоритет.")
        };
        uint flags = 4u | priority; // CREATE_SUSPENDED
        var startup = new StartupInfo { Size = Marshal.SizeOf<StartupInfo>() };
        var directory = Path.GetDirectoryName(path)!;
        ProcessInfo child;
        var command = new StringBuilder($"\"{path}\"");
        if (!CreateProcessW(path, command, 0, 0, false, flags, 0, directory, ref startup, out child))
            throw new Win32Exception();
        try
        {
            if (mask != 0) Restrict(child.Process, mask);
            if (ResumeThread(child.Thread) == uint.MaxValue) throw new Win32Exception();
        }
        catch { TerminateProcess(child.Process, 1); throw; }
        finally { CloseHandle(child.Thread); CloseHandle(child.Process); }
    }

    public static int RunWorker(string payload)
    {
        try
        {
            using var identity = WindowsIdentity.GetCurrent();
            if (identity.IsSystem || new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator)) return 5;
            Start(JsonSerializer.Deserialize<Request>(Convert.FromBase64String(payload))!);
            return 0;
        }
        catch (Win32Exception e) { return e.NativeErrorCode; }
        catch (FileNotFoundException) { return 2; }
        catch { return 87; }
    }

    // No triggers or saved credentials. The temporary task runs under the user's normal account.
    public static void Schedule(Request request) =>
        ScheduleWorker("--user-launch " + Convert.ToBase64String(JsonSerializer.SerializeToUtf8Bytes(request)));

    public static void ScheduleUninstall(string identity) => ScheduleWorker("--user-uninstall " + identity);

    static void ScheduleWorker(string arguments)
    {
        dynamic scheduler = Activator.CreateInstance(Type.GetTypeFromProgID("Schedule.Service", true)!)!;
        scheduler.Connect();
        dynamic folder = scheduler.GetFolder(@"\");
        dynamic definition = scheduler.NewTask(0);
        definition.Settings.DisallowStartIfOnBatteries = false;
        definition.Settings.StopIfGoingOnBatteries = false;
        definition.Settings.ExecutionTimeLimit = "PT0S";
        definition.Settings.Priority = 5;
        dynamic action = definition.Actions.Create(0);
        action.Path = Application.ExecutablePath;
        action.WorkingDirectory = AppContext.BaseDirectory;
        action.Arguments = arguments;
        string name = "Pulse-Launch-" + Guid.NewGuid().ToString("N");
        using var identity = WindowsIdentity.GetCurrent();
        definition.Principal.RunLevel = 0;
        dynamic task = folder.RegisterTaskDefinition(name, definition, 2, identity.Name, null, 3,
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)");
        try
        {
            task.Run(null);
            var timer = Stopwatch.StartNew();
            while (true)
            {
                Thread.Sleep(100);
                int result = task.LastTaskResult;
                if (task.State == 3 && result != 0x41303 && result != 0x41301)
                {
                    if (result != 0) throw new Win32Exception(result);
                    return;
                }
                if (timer.Elapsed.TotalSeconds > 20) throw new TimeoutException("Не удалось подтвердить запуск программы.");
            }
        }
        finally { folder.DeleteTask(name, 0); }
    }
}
