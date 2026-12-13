using System.Text.RegularExpressions;
using Microsoft.Win32;

static class GameCatalog
{
    static readonly EnumerationOptions Local = new()
    {
        IgnoreInaccessible = true,
        AttributesToSkip = FileAttributes.ReparsePoint | FileAttributes.Hidden
    };

    static IEnumerable<string> Folders(string root)
    {
        try { return Directory.GetDirectories(root, "*", Local); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return []; }
    }

    static IEnumerable<string> Files(string root, string pattern)
    {
        try { return Directory.GetFiles(root, pattern, Local); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return []; }
    }

    // Read just the scalar fields used by libraryfolders.vdf and appmanifest_*.acf.
    static IEnumerable<(string Key, string Value)> Fields(string file)
    {
        string[] lines;
        try { lines = File.ReadAllLines(file); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { yield break; }
        foreach (string line in lines)
        {
            var parts = line.Split('"');
            if (parts.Length >= 5) yield return (parts[1].ToLowerInvariant(), parts[3].Replace(@"\\", @"\"));
        }
    }

    static IEnumerable<string> Executables(string root)
    {
        // Only check known binary directories and Unreal project folders, never asset trees.
        foreach (var sub in new[] { "", "Game", "Content", "bin", @"bin\x64", @"bin\win64",
            @"game\bin\win64", @"Binaries\Win64", @"Binaries\Win32", "x64", "Win64" })
            foreach (var file in Files(Path.Combine(root, sub), "*.exe")) yield return file;
        foreach (var project in Folders(root))
        {
            if (Path.GetFileName(project).Equals("Engine", StringComparison.OrdinalIgnoreCase)) continue;
            foreach (var file in Files(Path.Combine(project, "Binaries", "Win64"), "*.exe")) yield return file;
        }
    }

    static string? GameFile(string root, string title)
    {
        static string Normalize(string name) => Regex.Replace(name.ToLowerInvariant(), @"[^\p{L}\d]", "");
        string key = Normalize(title);
        var candidates = new List<(string Path, int Score, long Size)>();
        foreach (var file in Executables(root))
        {
            string stem = Path.GetFileNameWithoutExtension(file);
            if (Regex.IsMatch(stem, @"^(unins|setup|install|crash|vconsole|vc_redist|vcredist|dxsetup|unitycrash|update|cleanup|easyanticheat)|reporter|helper|protocolselector|legacy_app|prelauncher", RegexOptions.IgnoreCase)) continue;
            int score = Normalize(stem) == key ? 3 : stem.EndsWith("-Shipping", StringComparison.OrdinalIgnoreCase) ? 2 : 1;
            try { candidates.Add((file, score, new FileInfo(file).Length)); }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
        }
        return candidates.OrderByDescending(c => c.Score).ThenByDescending(c => c.Size).FirstOrDefault().Path;
    }

    public static IEnumerable<(string Title, string Path)> Discover()
    {
        var libraries = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var roots = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        if (Registry.GetValue(@"HKEY_CURRENT_USER\Software\Valve\Steam", "SteamPath", null) is string steam)
        {
            libraries.Add(Path.GetFullPath(steam));
            foreach (var (key, value) in Fields(Path.Combine(steam, "steamapps", "libraryfolders.vdf")))
                if (key == "path" && Path.IsPathFullyQualified(value) && !value.StartsWith(@"\"))
                    libraries.Add(value);
        }
        foreach (var drive in DriveInfo.GetDrives().Where(d => d.DriveType == DriveType.Fixed && d.IsReady))
        {
            libraries.Add(Path.Combine(drive.Name, "SteamLibrary"));
            foreach (var folder in new[] { "Games", "Игры", "XboxGames", "GOG Games", @"Program Files\Epic Games" })
                foreach (var root in Folders(Path.Combine(drive.Name, folder)))
                    roots.TryAdd(root, Path.GetFileName(root));
        }
        foreach (var library in libraries)
        {
            var apps = Path.Combine(library, "steamapps");
            foreach (var file in Files(apps, "appmanifest_*.acf"))
            {
                string? name = null, dir = null;
                foreach (var (key, value) in Fields(file))
                {
                    if (key == "name") name ??= value;
                    if (key == "installdir") dir ??= value;
                }
                if (string.IsNullOrWhiteSpace(name) || string.IsNullOrWhiteSpace(dir) ||
                    dir != Path.GetFileName(dir) || dir is "." or ".." or "SteamVR" or "Steamworks Shared") continue;
                roots[Path.Combine(apps, "common", dir)] = name;
            }
        }
        foreach (var (root, title) in roots)
            if (Directory.Exists(root) && GameFile(root, title) is string exe) yield return (title, exe);
    }
}
