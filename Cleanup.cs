static class Cleanup
{
    public record Candidate(string Category, string Path, long Bytes, DateTime Modified)
    {
        public bool Unchanged()
        {
            try
            {
                var file = new FileInfo(Path);
                return Safe(file) && file.LastWriteTimeUtc == Modified && file.Length == Bytes;
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return false; }
        }
    }

    static bool Safe(FileInfo file)
    {
        if (!file.Exists || file.FullName.Length >= 260 || file.FullName.StartsWith(@"\\") ||
           (file.Attributes & (FileAttributes.ReadOnly | FileAttributes.System | FileAttributes.ReparsePoint | FileAttributes.Offline)) != 0) return false;
        for (var p = file.Directory; p != null; p = p.Parent)
            if (p.Attributes.HasFlag(FileAttributes.ReparsePoint)) return false;
        return true;
    }

    public static List<Candidate> Find(CancellationToken token, int days = 7, bool oldCacheOnly = false)
    {
        string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if (days is not (1 or 3 or 7 or 30)) throw new ArgumentOutOfRangeException(nameof(days));
        var cutoff = DateTime.UtcNow.AddDays(-days);
        var result = new List<Candidate>();
        var options = new EnumerationOptions
        {
            RecurseSubdirectories = true,
            MaxRecursionDepth = 20,
            AttributesToSkip = FileAttributes.ReparsePoint | FileAttributes.System | FileAttributes.Offline,
            IgnoreInaccessible = true
        };
        void Collect(string category, string dir, bool cache = true)
        {
            try
            {
                var root = new DirectoryInfo(dir);
                if (!root.Exists || root.Attributes.HasFlag(FileAttributes.ReparsePoint)) return;
                foreach (var file in root.EnumerateFiles("*", options))
                {
                    token.ThrowIfCancellationRequested();
                    try
                    {
                        if ((!cache || oldCacheOnly) && (file.LastWriteTimeUtc >= cutoff || file.CreationTimeUtc >= cutoff)) continue;
                        if (file.Length > 0 && Safe(file))
                            result.Add(new(category, file.FullName, file.Length, file.LastWriteTimeUtc));
                    }
                    catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
                }
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
        }
        Collect("Временные файлы", Path.Combine(local, "Temp"), cache: false);
        Collect("Кеш шейдеров DirectX", Path.Combine(local, "D3DSCache"));
        foreach (var browser in new[] { ("Chrome", @"Google\Chrome\User Data"), ("Edge", @"Microsoft\Edge\User Data") })
        {
            string path = Path.Combine(local, browser.Item2);
            if (!Directory.Exists(path)) continue;
            foreach (var profile in new DirectoryInfo(path).EnumerateDirectories())
                if ((profile.Name == "Default" || profile.Name.StartsWith("Profile ")) && !profile.Attributes.HasFlag(FileAttributes.ReparsePoint))
                    Collect("Кеш " + browser.Item1, Path.Combine(profile.FullName, "Cache", "Cache_Data"));
        }
        return result.OrderByDescending(x => x.Bytes).ToList();
    }
}
