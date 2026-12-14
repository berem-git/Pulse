using Microsoft.Win32;
using System.Diagnostics;

static class AppRemoval
{
    const string Root = @"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    public record App(string Name, string Vendor, string Version, bool User, RegistryView View, string Key, bool Msi, string Location, string Command);
    public record Remnant(string Path, bool RegistryEntry, long Stamp);
    static readonly StringComparer Same = StringComparer.OrdinalIgnoreCase;

    public static List<App> List()
    {
        var apps = new List<App>();
        foreach (var view in new[] { RegistryView.Registry64, RegistryView.Registry32 })
        foreach (bool user in new[] { false, true })
        {
            using var hive = RegistryKey.OpenBaseKey(user ? RegistryHive.CurrentUser : RegistryHive.LocalMachine, view);
            using var root = hive.OpenSubKey(Root);
            if (root == null) continue;
            foreach (string id in root.GetSubKeyNames())
            {
                using var k = root.OpenSubKey(id);
                if (k == null) continue;
                string Read(string key) => (k.GetValue(key, null, RegistryValueOptions.DoNotExpandEnvironmentNames) as string)?.Trim() ?? "";
                string name = Read("DisplayName");
                if (name.Length == 0 || k.GetValue("SystemComponent") is 1 || k.GetValue("NoRemove") is 1 ||
                    Read("ParentKeyName") != "" || Read("ReleaseType").Contains("Update") || Read("UninstallString") == "") continue;
                bool msi = !user && k.GetValue("WindowsInstaller") is 1 && Guid.TryParseExact(id, "B", out _);
                apps.Add(new(name, Read("Publisher"), Read("DisplayVersion"), user, view, id, msi, Read("InstallLocation"), Read("UninstallString")));
            }
        }
        return apps.DistinctBy(a => (a.User,a.Key,a.Name,a.Version)).OrderBy(a => a.Name).ToList();
    }

    public record Wizard(string File,string Arguments);

    // Parse only a local executable. Never forward a registry command to a shell interpreter.
    public static Wizard? Resolve(App app)
    {
        if (app.Msi)
            return new(Path.Combine(Environment.SystemDirectory,"msiexec.exe"),"/x "+Guid.Parse(app.Key).ToString("B"));
        var command=Environment.ExpandEnvironmentVariables(app.Command).Trim();
        if (command.Length==0 || command.Any(char.IsControl)) return null;
        bool quoted=command.StartsWith('"');
        int end=quoted ? command.IndexOf('"',1) : command.IndexOf(".exe",StringComparison.OrdinalIgnoreCase);
        if (end<1) return null;
        if (!quoted) end+=4;
        int tail=end+(quoted?1:0);
        if (tail<command.Length && command[tail]!=' ') return null;
        string file=command[(quoted?1:0)..end];
        string args=command[tail..].Trim();
        if (file.Length<7 || !char.IsAsciiLetter(file[0]) || file[1]!=':' || file[2]!='\\' ||
            file[3..].Contains(':') || !file.EndsWith(".exe",StringComparison.OrdinalIgnoreCase) ||
            !Same.Equals(Path.GetFullPath(file),file)) return null;
        string name=Path.GetFileNameWithoutExtension(file).ToLowerInvariant();
        if (!(name.StartsWith("unins",StringComparison.Ordinal) || name.EndsWith("uninstall",StringComparison.Ordinal) ||
            name is "helper" or "setup" or "setupme" or "setupserialio" or "officeclicktorun" ||
            (name is "update" or "steam" or "epicgameslaunchersetup" && args.Contains("uninstall",StringComparison.OrdinalIgnoreCase)))) return null;
        return new(file,args);
    }

    public static bool SupportsDirect(App app)
    {
        try { return Resolve(app)!=null; }
        catch (Exception) { return false; }
    }

    public static bool Registered(App app)
    {
        using var hive=RegistryKey.OpenBaseKey(app.User?RegistryHive.CurrentUser:RegistryHive.LocalMachine,app.View);
        using var key=hive.OpenSubKey(Root+@"\"+app.Key);
        return key!=null;
    }

    // Pass an opaque identity to the normal-user worker, never a command or arguments.
    static string Identity(App app) => Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(
        System.Text.Json.JsonSerializer.SerializeToUtf8Bytes(app)));

    public static void Start(App app,bool windows)
    {
        if (!List().Contains(app)) throw new IOException("Список изменился. Обновите его.");
        if (windows)
            Process.Start(new ProcessStartInfo("ms-settings:appsfeatures") { UseShellExecute = true })?.Dispose();
        else
            ProgramLauncher.ScheduleUninstall(Identity(app));
    }

    public static int RunWorker(string identity)
    {
        try
        {
            using var current=System.Security.Principal.WindowsIdentity.GetCurrent();
            if (current.IsSystem || new System.Security.Principal.WindowsPrincipal(current)
                .IsInRole(System.Security.Principal.WindowsBuiltInRole.Administrator)) return 5;
            var app=List().Single(a=>Identity(a)==identity);
            var wizard=Resolve(app);
            if (wizard==null || !File.Exists(wizard.File) || new DriveInfo(wizard.File).DriveType!=DriveType.Fixed) return 2;
            using var process=Process.Start(new ProcessStartInfo(wizard.File,wizard.Arguments)
                {UseShellExecute=true,WorkingDirectory=Path.GetDirectoryName(wizard.File)!});
            return 0;
        }
        catch(System.ComponentModel.Win32Exception e) { return e.NativeErrorCode; }
        catch { return 87; }
    }

    static readonly string[] Reserved = ["Microsoft","Windows","Programs","Packages","Temp","Local","Roaming","Pulse",
        "Classes","Policies","Clients","Common","Common Files","Application Data","Software","Google","Mozilla",
        "Intel","AMD","NVIDIA","NVIDIA Corporation","Drivers","System","Documents","Cache","Data","Apps","Vendor"];
    internal static bool Segment(string s) => s.Length is >= 3 and <= 100 && s == s.Trim().TrimEnd('.') &&
        !s.Contains('~') && !s.Any(char.IsControl) && s.IndexOfAny(Path.GetInvalidFileNameChars()) < 0 &&
        !Reserved.Contains(s, Same) && s.Any(char.IsLetter);

    static bool Regular(DirectoryInfo dir)
    {
        for (var d = dir; d != null; d = d.Parent)
            if (!d.Exists || d.Attributes.HasFlag(FileAttributes.ReparsePoint)) return false;
        return !dir.FullName.StartsWith(@"\\") && new DriveInfo(dir.FullName).DriveType == DriveType.Fixed;
    }

    public static List<Remnant> Find(App app, bool after)
    {
        var apps = List();
        if (after)
        {
            using var hive = RegistryKey.OpenBaseKey(app.User ? RegistryHive.CurrentUser : RegistryHive.LocalMachine, app.View);
            using var installed = hive.OpenSubKey(Root + @"\" + app.Key);
            if (installed != null || apps.Any(a => Same.Equals(a.Name,app.Name)))
                throw new IOException("Программа ещё зарегистрирована. Дождитесь окончания удаления и повторите проверку.");
        }
        else if (!apps.Contains(app)) throw new IOException("Обновите список программ.");
        var found = new List<Remnant>();
        if (!Segment(app.Name) || Same.Equals(app.Name,app.Vendor) ||
            apps.Any(a => a != app && (a.Name.StartsWith(app.Name, StringComparison.OrdinalIgnoreCase) ||
                Same.Equals(a.Vendor,app.Name)))) return found;
        var paths = new List<string> { app.Name };
        if (Segment(app.Vendor)) paths.Add(Path.Combine(app.Vendor,app.Name));
        foreach (var relative in paths)
        {
            foreach (var folder in new[] { Environment.SpecialFolder.LocalApplicationData, Environment.SpecialFolder.ApplicationData })
            {
                var root = Environment.GetFolderPath(folder);
                if (!Path.IsPathFullyQualified(root)) continue;
                var dir = new DirectoryInfo(Path.Combine(root,relative));
                // A bare AppData name is insufficient evidence without a matching installation path.
                if (relative == app.Name && (!Path.IsPathFullyQualified(app.Location) ||
                    !Same.Equals(Path.GetFileName(app.Location.TrimEnd('\\')),app.Name))) continue;
                if (!Regular(dir) || AppContext.BaseDirectory.StartsWith(dir.FullName + @"\",StringComparison.OrdinalIgnoreCase)) continue;
                found.Add(new(dir.FullName,false,dir.CreationTimeUtc.Ticks));
            }
            // Only a product leaf under its publisher. Never remove vendor or machine-wide trees.
            if (relative == app.Name) continue;
            using var key = Registry.CurrentUser.OpenSubKey(@"Software\" + relative);
            if (key != null && key.SubKeyCount == 0)
                found.Add(new(@"HKCU\Software\" + relative,true,KeyStamp(key)));
        }
        return found.Distinct().ToList();
    }

    static long KeyStamp(RegistryKey key)
    {
        var hash = new HashCode();
        foreach (var name in key.GetValueNames().Order(StringComparer.Ordinal))
        {
            hash.Add(name);
            hash.Add(key.GetValueKind(name));
            switch (key.GetValue(name, null, RegistryValueOptions.DoNotExpandEnvironmentNames))
            {
                case byte[] bytes: hash.AddBytes(bytes); break;
                case string[] lines: foreach (var line in lines) hash.Add(line); break;
                case { } value: hash.Add(value); break;
                default: throw new IOException("Не удалось проверить значения реестра.");
            }
        }
        return hash.ToHashCode();
    }

    public static string BackupAndRemove(Remnant item)
    {
        string key = item.Path[5..];
        string dir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"Pulse","RegistryBackups");
        if (!Regular(Directory.CreateDirectory(dir))) throw new IOException("Папка для копии недоступна.");
        string file = Path.Combine(dir, Guid.NewGuid().ToString("N") + ".reg");
        using var process = Process.Start(new ProcessStartInfo(Path.Combine(Environment.SystemDirectory,"reg.exe"))
            { UseShellExecute=false, CreateNoWindow=true, ArgumentList={ "export",item.Path,file } })!;
        process.WaitForExit();
        if (process.ExitCode != 0 || new FileInfo(file).Length < 64) throw new IOException("Не удалось сохранить ключ. Удаление отменено.");
        using (var current = Registry.CurrentUser.OpenSubKey(key))
            if (current == null || current.SubKeyCount != 0 || KeyStamp(current) != item.Stamp)
                throw new IOException("Ключ изменился. Повторите проверку.");
        Registry.CurrentUser.DeleteSubKey(key);
        return file;
    }

    public static void CheckFolder(Remnant item)
    {
        var dir = new DirectoryInfo(item.Path);
        if (!Regular(dir) || dir.CreationTimeUtc.Ticks != item.Stamp) throw new IOException("Папка изменилась.");
        var pending = new Stack<DirectoryInfo>();
        pending.Push(dir);
        while (pending.TryPop(out var next))
            foreach (var entry in next.EnumerateFileSystemInfos())
            {
                if (entry.Attributes.HasFlag(FileAttributes.ReparsePoint))
                    throw new IOException("В папке есть ссылки. Очистка пропущена.");
                if (entry is DirectoryInfo child) pending.Push(child);
            }
    }
}
