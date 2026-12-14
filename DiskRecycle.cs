using System.Runtime.InteropServices;

static class DiskRecycle
{
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct Operation
    {
        public IntPtr Owner;
        public uint Function;
        public string From;
        public IntPtr To;
        public ushort Flags;
        public bool Aborted;
        public IntPtr Mappings, Title;
    }

    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    static extern int SHFileOperation(ref Operation op);

    public static Task Run(string path, IntPtr owner) => Run([path], owner);

    public static Task Run(string[] paths, IntPtr owner)
    {
        foreach (string path in paths)
            if (path.StartsWith(@"\\") || new DriveInfo(path).DriveType != DriveType.Fixed ||
                path.Length >= 260 || path.IndexOfAny(['*', '?']) >= 0)
                throw new IOException("Для этого пути корзина недоступна.");
        var done = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var worker = new Thread(() =>
        {
            try
            {
                // FO_DELETE, FOF_ALLOWUNDO | FOF_WANTNUKEWARNING. Keep Windows prompts enabled.
                var op = new Operation { Owner = owner, Function = 3, From = string.Join("\0", paths) + "\0\0", Flags = 0x4040 };
                int code = SHFileOperation(ref op);
                if (op.Aborted) done.SetCanceled();
                else if (code != 0) done.SetException(new IOException($"Windows не удалось удалить объект (код {code})."));
                else done.SetResult();
            }
            catch (Exception e) { done.SetException(e); }
        });
        worker.SetApartmentState(ApartmentState.STA);
        worker.Start();
        return done.Task;
    }
}
