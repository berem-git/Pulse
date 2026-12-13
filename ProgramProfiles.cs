using System.Text.Json;

sealed class ProgramProfiles
{
    public record Profile(string Path, string Priority, int[] Threads);
    record Store(ProgramLauncher.Cpu[] Cpus, List<Profile> Profiles);
    static readonly string FilePath = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Pulse", "programs.json");
    public ProgramLauncher.Cpu[] Cpus { get; private set; } = [];
    public List<Profile> Items { get; private set; } = [];
    public Profile? Selected { get; private set; }
    public void Load()
    {
        Cpus = ProgramLauncher.Topology();
        if (!File.Exists(FilePath)) return;
        var store = JsonSerializer.Deserialize<Store>(File.ReadAllText(FilePath)) ?? throw new InvalidDataException();
        bool same = Cpus.SequenceEqual(store.Cpus);
        Items = store.Profiles.Select(p => same ? p : Default(p.Path) with { Priority = p.Priority }).ToList();
        Selected = Items.FirstOrDefault();
    }

    Profile Default(string path) => new(path, "default", Cpus.Select(c => c.Id).ToArray());
    public void Select(int index) => Selected = Items[index];
    public void Add(string path)
    {
        var existing = Items.Find(p => string.Equals(p.Path, path, StringComparison.OrdinalIgnoreCase));
        if (existing != null) { Selected = existing; return; }
        var profile = Default(path);
        Commit([profile, .. Items], profile);
    }

    public void Remove()
    {
        var next = Items.Where(p => p != Selected).ToList();
        Commit(next, next.FirstOrDefault());
    }

    public void Change(string priority, int[] threads)
    {
        if (Selected is null) return;
        if (Cpus.Length > 0) ProgramLauncher.Mask(Cpus, threads);
        var profile = Selected with { Priority = priority, Threads = threads };
        Commit(Items.Select(p => p == Selected ? profile : p).ToList(), profile);
    }

    void Commit(List<Profile> items, Profile? selected)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
        File.WriteAllText(FilePath + ".tmp", JsonSerializer.Serialize(new Store(Cpus, items)));
        File.Move(FilePath + ".tmp", FilePath, true);
        Items = items;
        Selected = selected;
    }
}
