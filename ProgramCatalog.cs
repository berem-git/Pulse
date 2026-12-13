using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.Win32;

static class ProgramCatalog
{
    public record Entry(string Name, string Path, bool Running, bool Game = false);

    public static string? ReadIcon(string path)
    {
        try
        {
            if (path.StartsWith(@"\\") || !File.Exists(path)) return null;
            using var icon = Icon.ExtractIcon(path, 0, 32) ?? Icon.ExtractAssociatedIcon(path);
            if (icon is null) return null;
            using var bitmap = icon.ToBitmap();
            using var png = new MemoryStream();
            bitmap.Save(png, System.Drawing.Imaging.ImageFormat.Png);
            return "data:image/png;base64," + Convert.ToBase64String(png.ToArray());
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or ArgumentException
            or ExternalException or System.ComponentModel.Win32Exception) { return null; }
    }

    // One snapshot on opening the Programs tab. No background indexing or drive scan.
    public static Entry[] Discover()
    {
        var found = new Dictionary<string, Entry>(StringComparer.OrdinalIgnoreCase);
        foreach (var (title, exe) in GameCatalog.Discover())
            found[exe] = new(title, exe, false, Game: true);
        void Add(string? target, string? label = null, bool running = false)
        {
            if (string.IsNullOrWhiteSpace(target)) return;
            string path = Environment.ExpandEnvironmentVariables(target.Trim().Trim('"'));
            if (!path.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) || !Path.IsPathFullyQualified(path)
                || path.StartsWith(@"\\") || !File.Exists(path)) return;
            string file = Path.GetFileNameWithoutExtension(path);
            if (file.StartsWith("unins", StringComparison.OrdinalIgnoreCase) ||
                file.Equals("Pulse", StringComparison.OrdinalIgnoreCase)) return;
            if (found.TryGetValue(path, out var previous))
            {
                if (running) found[path] = previous with { Running = true };
                return;
            }
            found[path] = new(label ?? file, path, running);
        }

        var type = Type.GetTypeFromProgID("WScript.Shell");
        if (type != null)
        {
            dynamic shell = Activator.CreateInstance(type)!;
            try
            {
                foreach (var folder in new[] { Environment.SpecialFolder.Programs, Environment.SpecialFolder.CommonPrograms,
                    Environment.SpecialFolder.DesktopDirectory, Environment.SpecialFolder.CommonDesktopDirectory })
                {
                    string root = Environment.GetFolderPath(folder);
                    if (!Directory.Exists(root)) continue;
                    var options = new EnumerationOptions { IgnoreInaccessible = true,
                        RecurseSubdirectories = folder is Environment.SpecialFolder.Programs or Environment.SpecialFolder.CommonPrograms,
                        AttributesToSkip = FileAttributes.ReparsePoint | FileAttributes.Hidden };
                    try
                    {
                        foreach (string file in Directory.EnumerateFiles(root, "*.lnk", options))
                        {
                            try
                            {
                                dynamic link = shell.CreateShortcut(file);
                                try
                                {
                                    if (string.IsNullOrWhiteSpace((string?)link.Arguments))
                                        Add((string?)link.TargetPath, Path.GetFileNameWithoutExtension(file));
                                }
                                finally { Marshal.ReleaseComObject(link); }
                            }
                            catch (COMException) { /* broken shortcut */ }
                        }
                    }
                    catch (IOException) { /* folder removed during enumeration */ }
                }
            }
            finally { Marshal.ReleaseComObject(shell); }
        }

        foreach (var hive in new[] { Registry.CurrentUser, Registry.LocalMachine })
        {
            using var apps = hive.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\App Paths");
            if (apps == null) continue;
            foreach (var name in apps.GetSubKeyNames())
            {
                try
                {
                    using var key = apps.OpenSubKey(name);
                    Add(key?.GetValue(null) as string);
                }
                catch (UnauthorizedAccessException) { }
            }
        }
        foreach (var process in Process.GetProcesses())
        {
            using (process)
            {
                try
                {
                    if (process.MainWindowHandle != 0 && process.Id != Environment.ProcessId)
                        Add(process.MainModule?.FileName, running: true);
                }
                catch (Exception e) when (e is InvalidOperationException or System.ComponentModel.Win32Exception or NotSupportedException) { }
            }
        }
        return found.Values.OrderBy(x => x.Name, StringComparer.CurrentCultureIgnoreCase).ToArray();
    }
}
