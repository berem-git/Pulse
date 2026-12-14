using Microsoft.Win32;

static class StartupItems
{
    const string Base = @"Software\Microsoft\Windows\CurrentVersion\";
    const string Approved = Base + @"Explorer\StartupApproved\";
    public record Entry(string Name, string Scope, string Group, bool Enabled, bool Editable);

    public static List<Entry> List()
    {
        var entries = new List<Entry>();
        foreach (bool user in new[] { true, false })
        {
            var hive = user ? Registry.CurrentUser : Registry.LocalMachine;
            void Add(string group, IEnumerable<string> names)
            {
                using var states = hive.OpenSubKey(Approved + group);
                foreach (string name in names.Where(n => n.Length > 0))
                {
                    var state = states?.GetValue(name) as byte[];
                    entries.Add(new(name, user ? "Мой профиль" : "Все пользователи", group,
                        state == null || state.Length == 0 || state[0] % 2 == 0,
                        state == null || state.Length == 12 && state[0] is 2 or 3));
                }
            }
            using var run = hive.OpenSubKey(Base + "Run");
            if (run != null) Add("Run", run.GetValueNames());
            if (!user)
            {
                using var x86 = hive.OpenSubKey(@"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run");
                if (x86 != null) Add("Run32", x86.GetValueNames());
            }
            string dir = Environment.GetFolderPath(user ? Environment.SpecialFolder.Startup : Environment.SpecialFolder.CommonStartup);
            if (Directory.Exists(dir)) Add("StartupFolder", Directory.EnumerateFiles(dir).Where(p => !p.EndsWith(".ini", StringComparison.OrdinalIgnoreCase)).Select(p => Path.GetFileName(p)));
        }
        return entries.OrderBy(e => e.Name).ToList();
    }

    public static void Toggle(Entry item)
    {
        if (!item.Editable || !List().Contains(item)) throw new IOException("Обновите список автозагрузки.");
        var hive = item.Scope == "Мой профиль" ? Registry.CurrentUser : Registry.LocalMachine;
        using var states = hive.CreateSubKey(Approved + item.Group);
        byte[] value = new byte[12];
        value[0] = item.Enabled ? (byte)3 : (byte)2;
        if (item.Enabled) BitConverter.GetBytes(DateTime.UtcNow.ToFileTimeUtc()).CopyTo(value, 4);
        states.SetValue(item.Name, value, RegistryValueKind.Binary);
    }
}
