using Microsoft.Win32;
using System.Management;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

static class PcInfo
{
    const string Storage = @"root\Microsoft\Windows\Storage";
    public record Module(string Slot, string Type, string Manufacturer, string Model, string Capacity, string Speed, string Voltage);
    public record Card(string Title, Dictionary<string, string> Fields, List<Module>? Modules = null);
    static List<T> Read<T>(string table, Func<ManagementBaseObject, T> map, string scope = @"root\cimv2")
    {
        using var query = new ManagementObjectSearcher(scope, "SELECT * FROM " + table);
        using var rows = query.Get();
        var result = new List<T>();
        foreach (ManagementBaseObject row in rows)
        {
            using (row) result.Add(map(row));
        }
        return result;
    }
    static string Field(ManagementBaseObject row, string key) => row[key]?.ToString()?.Trim() is { Length: > 0 } s ? s : "—";
    static string Size(object? bytes) => bytes == null ? "—" : $"{Convert.ToDouble(bytes) / 1073741824:N0} ГБ";

    static List<T> Optional<T>(string table, Func<ManagementBaseObject, T> map)
    {
        try { return Read(table, map); }
        catch (Exception e) when (e is ManagementException or UnauthorizedAccessException or COMException) { return []; }
    }

    static string Date(object? input) =>
        input is string d && DateTime.TryParseExact(d[..Math.Min(8, d.Length)], "yyyyMMdd", null, System.Globalization.DateTimeStyles.None, out var date)
            ? date.ToString("dd.MM.yyyy") : "—";

    static string VideoMemory(string model)
    {
        try
        {
            using var adapters = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}");
            foreach (var name in adapters?.GetSubKeyNames() ?? [])
            {
                if (!int.TryParse(name, out _)) continue;
                using var key = adapters!.OpenSubKey(name);
                if (key?.GetValue("DriverDesc") is string desc && desc.Equals(model, StringComparison.OrdinalIgnoreCase)
                    && key.GetValue("HardwareInformation.qwMemorySize") is long bytes && bytes > 0)
                    return Size(bytes);
            }
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or System.Security.SecurityException) { }
        return "—";
    }

    static Card Memory()
    {
        var modules = Optional("Win32_PhysicalMemory", r =>
        {
            var slot = Field(r, "DeviceLocator");
            int dimm = slot.IndexOf("DIMM", StringComparison.OrdinalIgnoreCase);
            var type = Field(r, "SMBIOSMemoryType") switch
            {
                "24" => "DDR3",
                "26" => "DDR4",
                "30" => "LPDDR4",
                "34" => "DDR5",
                "35" => "LPDDR5",
                _ => "—"
            };
            var rate = Convert.ToInt32(r["ConfiguredClockSpeed"]);
            var mv = Convert.ToInt32(r["ConfiguredVoltage"]);
            long bytes = Convert.ToInt64(r["Capacity"]);
            return (Bytes: bytes, Info: new Module(dimm < 0 ? slot : slot[dimm..], type, Field(r, "Manufacturer"), Field(r, "PartNumber"),
                Size(bytes), rate > 0 ? $"{rate} MT/s" : "—", mv > 0 ? $"{mv / 1000d:0.###} В" : "—"));
        });
        int slots = Optional("Win32_PhysicalMemoryArray WHERE Use=3", r => Convert.ToInt32(r["MemoryDevices"])).Sum();
        var summary = new Dictionary<string, string>();
        if (modules.Count > 0)
        {
            summary["Установлено"] = Size(modules.Sum(m => m.Bytes));
            summary["Конфигурация"] = string.Join(" + ", modules.GroupBy(m => m.Bytes).Select(g => $"{g.Count()} × {Size(g.Key)}"));
            summary["Занято слотов"] = slots >= modules.Count ? $"{modules.Count} из {slots}" : modules.Count.ToString();
        }
        foreach (var os in Optional("Win32_OperatingSystem", r => (Total: Convert.ToDouble(r["TotalVisibleMemorySize"]), Free: Convert.ToDouble(r["FreePhysicalMemory"]))))
        {
            if (os.Total <= 0) continue;
            summary["Используется"] = $"{(os.Total - os.Free) / 1048576:N1} ГБ";
            summary["Доступно"] = $"{os.Free / 1048576:N1} ГБ";
        }
        if (summary.Count == 0) summary["Состояние"] = "Нет данных";
        return new("Оперативная память", summary, modules.Select(m => m.Info).OrderBy(m => m.Slot).ToList());
    }

    public static List<Card> SystemCards()
    {
        var cards = new List<Card>();
        var processors = Optional("Win32_Processor", r =>
        {
            var fields = new Dictionary<string, string>
            {
                ["Модель"] = Field(r, "Name").Replace("(R)", "").Replace("(TM)", ""),
                ["Ядра / потоки"] = Field(r, "NumberOfCores") + " / " + Field(r, "NumberOfLogicalProcessors")
            };
            foreach (string level in new[] { "L2", "L3" })
                if (Convert.ToInt32(r[level + "CacheSize"]) is > 0 and var kb) fields["Кеш " + level] = $"{kb / 1024d:0.##} МБ";
            var socket = Field(r, "SocketDesignation");
            if (socket.StartsWith("LGA") || socket.StartsWith("AM") || socket.StartsWith("Socket")) fields["Сокет"] = socket;
            return new Card("Процессор", fields);
        });
        if (processors.Count == 1)
        {
            try
            {
                var classes = ProgramLauncher.Topology().DistinctBy(c => c.Core).GroupBy(c => c.Efficiency).OrderByDescending(g => g.Key).ToArray();
                if (classes.Length == 2) processors[0].Fields["Типы ядер"] = $"{classes[0].Count()} P-ядер · {classes[1].Count()} E-ядер";
            }
            catch (Exception e) when (e is System.ComponentModel.Win32Exception or InvalidDataException) { }
        }
        cards.AddRange(processors);
        cards.AddRange(Optional("Win32_VideoController", r =>
        {
            var name = Field(r, "Name");
            var fields = new Dictionary<string, string> { ["Модель"] = name, ["Видеопамять"] = VideoMemory(name) };
            if (r["CurrentHorizontalResolution"] is uint width && r["CurrentVerticalResolution"] is uint height)
                fields["Разрешение"] = $"{width} × {height}";
            if (r["CurrentRefreshRate"] is uint hz && hz > 1) fields["Частота обновления"] = $"{hz} Гц";
            fields["Драйвер"] = Field(r, "DriverVersion");
            fields["Дата драйвера"] = Date(r["DriverDate"]);
            return new Card("Видеокарта", fields);
        }));
        var board = new Dictionary<string, string>();
        foreach (var b in Optional("Win32_BaseBoard", r => (Name: Field(r, "Product"), Maker: Field(r, "Manufacturer"), Version: Field(r, "Version"))).Take(1))
        {
            board["Модель"] = b.Name; board["Производитель"] = b.Maker; board["Ревизия"] = b.Version;
        }
        foreach (var bios in Optional("Win32_BIOS", r => (Version: Field(r, "SMBIOSBIOSVersion"), Date: Date(r["ReleaseDate"]), Maker: Field(r, "Manufacturer"))).Take(1))
        {
            board["Версия BIOS"] = bios.Version; board["Дата BIOS"] = bios.Date; board["Разработчик BIOS"] = bios.Maker;
        }
        if (board.Count > 0) cards.Add(new("Материнская плата и BIOS", board));
        cards.AddRange(Optional("Win32_OperatingSystem", r =>
        {
            const string key = @"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion";
            var build = Field(r, "BuildNumber");
            if (Registry.GetValue(key, "UBR", null) is int revision) build += "." + revision;
            var uptime = TimeSpan.FromMilliseconds(Environment.TickCount64);
            return new Card("Windows", new()
            {
                ["Редакция"] = Field(r, "Caption"),
                ["Версия"] = Registry.GetValue(key, "DisplayVersion", null)?.ToString() ?? Field(r, "Version"),
                ["Сборка"] = build,
                ["Архитектура"] = Field(r, "OSArchitecture"),
                ["Дата установки"] = Date(r["InstallDate"]),
                ["Время работы"] = $"{uptime.Days} дн. {uptime.Hours} ч {uptime.Minutes} мин"
            });
        }));
        cards.Add(Memory());
        var devices = Optional(@"Win32_PnPEntity WHERE DeviceID LIKE 'PCI%'", r => (Name: Field(r, "Name"), Class: Field(r, "PNPClass")));
        string Category(string cls) => cls.ToUpperInvariant() switch
        {
            "NET" => "Сетевой адаптер",
            "DISPLAY" => "Видеокарта",
            "USB" => "Контроллер USB",
            "SCSIADAPTER" => "Контроллер накопителей",
            "HDC" => "Контроллер дисков",
            "MEDIA" => "Звуковое устройство",
            "BLUETOOTH" => "Адаптер Bluetooth",
            _ => cls
        };
        var pci = devices.Where(x => x.Class != "System").GroupBy(x => x.Name).OrderBy(g => Category(g.First().Class)).ThenBy(g => g.Key)
            .ToDictionary(g => g.Key, g => Category(g.First().Class) + (g.Count() > 1 ? $" × {g.Count()}" : ""));
        if (pci.Count > 0) cards.Add(new("Устройства PCI / PCIe", pci));
        return cards;
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern SafeFileHandle CreateFile(string path, uint access, uint share, IntPtr security, uint creation, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool DeviceIoControl(SafeFileHandle disk, uint code, byte[] input, int size, [Out] byte[] output, int length, out int returned, IntPtr overlap);

    // STORAGE_PROPERTY_QUERY + STORAGE_PROTOCOL_SPECIFIC_DATA, read-only SMART log page 02.
    static byte[]? Smart(int number)
    {
        using var disk = CreateFile(@"\\.\PhysicalDrive" + number, 0, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
        if (disk.IsInvalid) return null;
        foreach (int property in new[] { 50, 49 })
        {
            byte[] query = new byte[48 + 512], response = new byte[query.Length];
            int[] fields = [property, 0, 3, 2, 2, 0, 40, 512];
            Buffer.BlockCopy(fields, 0, query, 0, fields.Length * sizeof(int));
            if (!DeviceIoControl(disk, 0x2d1400, query, query.Length, response, response.Length, out int length, IntPtr.Zero)) continue;
            int offset = 8 + BitConverter.ToInt32(response, 24);
            if (offset >= 48 && offset <= length - 512 && BitConverter.ToInt32(response, 28) >= 512 &&
                response.AsSpan(offset, 512).IndexOfAnyExcept((byte)0) >= 0) return response[offset..];
        }
        return null;
    }

    public static List<Card> Drives()
    {
        var counters = new Dictionary<string, (string Temp, string Wear)>();
        try
        {
            foreach (var c in Read("MSFT_StorageReliabilityCounter", r => (Id: Field(r, "DeviceId"), Temp: Field(r, "Temperature"), Wear: Field(r, "Wear")), Storage))
                counters[c.Id] = (c.Temp, c.Wear);
        }
        catch (Exception e) when (e is ManagementException or UnauthorizedAccessException or COMException) { }
        return Read("MSFT_PhysicalDisk", r =>
        {
            string id = Field(r, "DeviceId"), bus = Field(r, "BusType") switch { "17" => "NVMe", "11" => "SATA", "7" => "USB", _ => "Диск" };
            var log = bus == "NVMe" && int.TryParse(id, out int number) ? Smart(number) : null;
            var values = counters.GetValueOrDefault(id);
            int temp = log != null ? BitConverter.ToUInt16(log, 1) - 273 : int.TryParse(values.Temp, out int t) ? t : 0;
            int wear = log != null ? log[5] : int.TryParse(values.Wear, out int w) ? w : -1;
            string health = Field(r, "HealthStatus") switch { "0" => "Исправен", "1" => "Внимание", "2" => "Ошибка", _ => "—" };
            if (log != null && log[0] != 0) health = "Предупреждение SMART";
            return new Card(Field(r, "FriendlyName"), new()
            {
                ["Диск " + id] = bus + " · " + Size(r["Size"]),
                ["Состояние"] = health,
                ["Температура"] = temp is > 0 and < 150 ? temp + " °C" : "—",
                ["Остаток ресурса"] = wear >= 0 ? Math.Max(0, 100 - wear) + " %" : "—",
                ["Записано"] = log == null ? "—" : $"{BitConverter.ToUInt64(log, 48) * 512000d / 1e12:N2} ТБ",
                ["Время работы"] = log == null ? "—" : $"{BitConverter.ToUInt64(log, 128):N0} ч"
            });
        }, Storage);
    }
}
