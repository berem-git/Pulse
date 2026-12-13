using System.Diagnostics;

// Depth-first layout keeps every subtree contiguous. Store a name once, reconstruct paths on demand.
sealed class DiskIndex
{
    readonly record struct Node(string Name, int Parent, long Bytes, int Files, int End);
    readonly List<Node> nodes = [];
    public int Skipped { get; private set; }
    public int Folders { get; private set; }
    public long Bytes => nodes[0].Bytes;
    public int Files => nodes[0].Files;
    public record Progress(int Files, int Folders, long Bytes, string Path);
    public record Row(int Id, string Name, long Bytes, int Files, string? Path = null, string? Extension = null);
    public record Result(Row[] Rows, Row[] Tiles, Row[] Trail, long Total, int Count, int Page, int Pages);

    public static DiskIndex Scan(string root, CancellationToken token, Action<Progress> report)
    {
        var index = new DiskIndex();
        var clock = Stopwatch.StartNew();
        int files = 0;
        long bytes = 0;
        void Visit(DirectoryInfo folder, int parent, int depth)
        {
            token.ThrowIfCancellationRequested();
            int id = index.nodes.Count, before = files;
            long start = bytes;
            index.nodes.Add(default);
            index.Folders++;
            try
            {
                foreach (var item in folder.EnumerateFileSystemInfos())
                {
                    token.ThrowIfCancellationRequested();
                    if (clock.ElapsedMilliseconds >= 250)
                    {
                        report(new(files, index.Folders, bytes, folder.FullName));
                        clock.Restart();
                    }
                    if ((item.Attributes & FileAttributes.ReparsePoint) != 0) { index.Skipped++; continue; }
                    if (item is DirectoryInfo sub)
                    {
                        if (depth >= 256) { index.Skipped++; continue; }
                        Visit(sub, id, depth + 1);
                    }
                    else if (item is FileInfo file)
                    {
                        long size = file.Length;
                        files++;
                        bytes += size;
                        index.nodes.Add(new(file.Name, id, size, -1, index.nodes.Count + 1));
                    }
                }
            }
            catch (Exception e) when (parent >= 0 && e is IOException or UnauthorizedAccessException)
            {
                index.Skipped++;
            }
            index.nodes[id] = new(parent < 0 ? folder.FullName : folder.Name, parent, bytes - start, files - before, index.nodes.Count);
        }
        Visit(new DirectoryInfo(root), -1, 0);
        return index;
    }

    public string FullPath(int id)
    {
        var parts = new Stack<string>();
        for (int i = id; i >= 0; i = nodes[i].Parent) parts.Push(nodes[i].Name);
        return Path.Combine(parts.ToArray());
    }

    Row Item(int i)
    {
        var n = nodes[i];
        return new(i, n.Name, n.Bytes, n.Files, FullPath(i));
    }

    public Result Query(int folder, string mode, string text, string? extension, string sort, int page, CancellationToken token)
    {
        const int pageSize = 80;
        var root = nodes[folder];
        if (root.Files < 0) throw new ArgumentException("Выберите папку.");
        var trail = new Stack<Row>();
        for (int i = folder; i >= 0; i = nodes[i].Parent) trail.Push(Item(i));

        var groups = new Dictionary<string, (long Bytes, int Count)>(StringComparer.OrdinalIgnoreCase);
        var ids = new List<int>();
        long total = 0;
        for (int i = folder + 1; i < root.End;)
        {
            token.ThrowIfCancellationRequested();
            int id = i;
            var n = nodes[id];
            i = mode == "tree" ? n.End : i + 1;
            if (mode != "tree" && n.Files >= 0) continue;
            if (mode == "types" || extension != null)
            {
                string ext = Path.GetExtension(n.Name);
                if (mode == "types")
                {
                    var prior = groups.GetValueOrDefault(ext);
                    groups[ext] = (prior.Bytes + n.Bytes, prior.Count + 1);
                    continue;
                }
                if (!ext.Equals(extension, StringComparison.OrdinalIgnoreCase)) continue;
            }
            if (!n.Name.Contains(text, StringComparison.OrdinalIgnoreCase)) continue;
            total += n.Bytes;
            ids.Add(id);
        }

        var types = groups.Select(g => new Row(-1, g.Key.Length == 0 ? "Без расширения" : g.Key.ToLowerInvariant(),
            g.Value.Bytes, g.Value.Count, Extension: g.Key)).Where(x => x.Name.Contains(text, StringComparison.OrdinalIgnoreCase)).ToArray();
        if (mode == "types")
        {
            ids.AddRange(Enumerable.Range(0, types.Length));
            total = types.Sum(x => x.Bytes);
        }
        long Size(int i) => mode == "types" ? types[i].Bytes : nodes[i].Bytes;
        string Name(int i) => mode == "types" ? types[i].Name : nodes[i].Name;
        Row View(int i) => mode == "types" ? types[i] : Item(i);
        int pages = Math.Max(1, (ids.Count + pageSize - 1) / pageSize);
        page = Math.Clamp(page, 0, pages - 1);
        var largest = ids.OrderByDescending(Size);
        var sorted = sort switch
        {
            "name" => ids.OrderBy(Name, StringComparer.CurrentCultureIgnoreCase),
            "small" => ids.OrderBy(Size),
            _ => largest
        };
        var rows = sorted.Skip(page * pageSize).Take(pageSize).Select(View).ToArray();
        token.ThrowIfCancellationRequested();
        var tiles = sort == "size" && page == 0 ? rows.Take(36).ToArray() : largest.Take(36).Select(View).ToArray();
        return new(rows, tiles, trail.ToArray(), total, ids.Count, page, pages);
    }
}
