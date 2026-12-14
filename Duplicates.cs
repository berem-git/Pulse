using System.Security.Cryptography;
using System.Diagnostics;

sealed partial class DiskIndex
{
    readonly List<List<int>> copies = [];
    static string Hash(string path, byte[] buffer, CancellationToken token, bool prefix = false)
    {
        using var stream = File.OpenRead(path);
        using var hash = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        while (true)
        {
            token.ThrowIfCancellationRequested();
            int n = stream.Read(buffer, 0, prefix ? 4096 : buffer.Length);
            if (n == 0) break;
            hash.AppendData(buffer, 0, n);
            if (prefix) break;
        }
        return Convert.ToHexString(hash.GetHashAndReset());
    }

    public int FindCopies(long minimum, CancellationToken token, Action<int> progress)
    {
        copies.Clear();
        var sizes = new Dictionary<long, List<int>>();
        for (int i = 1; i < nodes.Count; i++)
        {
            token.ThrowIfCancellationRequested();
            var n = nodes[i];
            if (removed.Contains(i) || n.Name.Equals("$Recycle.Bin", StringComparison.OrdinalIgnoreCase))
            { i = n.End - 1; continue; }
            if (n.Files >= 0 || n.Bytes < Math.Max(1, minimum)) continue;
            if (!sizes.TryGetValue(n.Bytes, out var group)) sizes[n.Bytes] = group = [];
            group.Add(i);
        }
        byte[] buffer = new byte[131072];
        int skipped = 0, count = 0;
        var clock = Stopwatch.StartNew();
        IEnumerable<List<int>> Match(List<int> ids, bool prefix)
        {
            var hits = new Dictionary<string, List<int>>();
            foreach (int id in ids)
            {
                token.ThrowIfCancellationRequested();
                if (clock.ElapsedMilliseconds > 300) { progress(count); clock.Restart(); }
                try
                {
                    string path = FullPath(id);
                    var f = new FileInfo(path);
                    if ((f.Attributes & (FileAttributes.Offline | FileAttributes.ReparsePoint | FileAttributes.System)) != 0 ||
                        f.Length != nodes[id].Bytes) { skipped++; continue; }
                    string key = Hash(path, buffer, token, prefix);
                    if (!hits.TryGetValue(key, out var group)) hits[key] = group = [];
                    group.Add(id);
                    count++;
                }
                catch (Exception e) when (e is IOException or UnauthorizedAccessException) { skipped++; }
            }
            return hits.Values.Where(g => g.Count > 1);
        }
        foreach (var pair in sizes.Where(x => x.Value.Count > 1).OrderByDescending(x => x.Key))
        {
            if (pair.Key <= 4096) copies.AddRange(Match(pair.Value, false));
            else foreach (var group in Match(pair.Value, true)) copies.AddRange(Match(group, false));
        }
        return skipped;
    }

    public object Copies(int page)
    {
        const int size = 12;
        int pages = Math.Max(1, (copies.Count + size - 1) / size);
        page = Math.Clamp(page, 0, pages - 1);
        return new
        {
            page,
            pages,
            count = copies.Count,
            bytes = copies.Sum(g => nodes[g[0]].Bytes * (g.Count - 1)),
            groups = copies.Skip(page * size).Take(size).Select(g => new { count = g.Count, rows = g.Take(100).Select(Item).ToArray() }).ToArray()
        };
    }

    public void VerifyCopy(int id, string path)
    {
        var group = copies.FirstOrDefault(g => g.Contains(id)) ?? throw new IOException("Повторите поиск дубликатов.");
        byte[] buffer = new byte[131072];
        var key = Hash(CheckedPath(id, path), buffer, default);
        foreach (int other in group)
        {
            if (other == id) continue;
            try
            {
                if (Hash(CheckedPath(other, FullPath(other)), buffer, default) == key) return;
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
        }
        throw new IOException("Другой доступной копии больше нет. Файл сохранён.");
    }

    public void ForgetCopy(int id)
    {
        copies.RemoveAll(g => g.Remove(id) && g.Count < 2);
    }
}
