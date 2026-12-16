using System.IO.MemoryMappedFiles;
using System.Text;
using System.Text.RegularExpressions;

// Read the already running HWiNFO instance on demand. No driver or background polling.
sealed class HardwareSnapshot
{
    readonly List<(string Device, string Label, double Value, double Maximum)> readings = [];

    public static HardwareSnapshot Read() => ReadOnce() ?? ReadOnce() ?? new();

    static HardwareSnapshot? ReadOnce()
    {
        try
        {
            using var map = MemoryMappedFile.OpenExisting(@"Global\HWiNFO_SENS_SM2", MemoryMappedFileRights.Read);
            using var view = map.CreateViewAccessor(0, 0, MemoryMappedFileAccess.Read);
            // SM2 v2 packed header. Bound both variable-stride tables before reading their fields.
            if (view.Capacity < 44 || view.ReadUInt32(0) != 0x53695748 || view.ReadInt32(4) != 2) return new();
            long timestamp = view.ReadInt64(12);
            long now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
            if (timestamp < now - 60 || timestamp > now + 5) return new();
            (int start, int stride, int count) Table(int offset, int minimum)
            {
                int start = view.ReadInt32(offset), stride = view.ReadInt32(offset+4), count = view.ReadInt32(offset+8);
                if (start < 44 || stride < minimum || count is < 0 or > 32768 ||
                    start + (long)stride * count > Math.Min(view.Capacity, 32L << 20)) throw new InvalidDataException();
                return (start, stride, count);
            }
            var devices = Table(20, 136);
            var values = Table(32, 308);
            byte[] buffer = new byte[128];
            string Name(int offset)
            {
                view.ReadArray(offset, buffer, 0, buffer.Length);
                int end = Array.IndexOf(buffer, (byte)0);
                return Encoding.ASCII.GetString(buffer, 0, end < 0 ? buffer.Length : end);
            }
            var names = new string[devices.count];
            for (int i = 0; i < names.Length; i++) names[i] = Name(devices.start + devices.stride*i + 8);
            var snapshot = new HardwareSnapshot();
            for (int i = 0; i < values.count; i++)
            {
                int pos = values.start + values.stride*i, device = view.ReadInt32(pos+4);
                if ((uint)device >= names.Length) continue;
                // SM2 stores current, minimum, maximum and average as consecutive doubles.
                snapshot.readings.Add((names[device], Name(pos+12), view.ReadDouble(pos+284), view.ReadDouble(pos+300)));
            }
            // A sensor refresh crossed the read. Retry once to avoid mixing samples.
            return view.ReadInt64(12) == timestamp ? snapshot : null;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or InvalidDataException or ArgumentException)
        { return new(); }
    }

    double? Find(string label, string device = "") => readings
        .Where(r => double.IsFinite(r.Value) && r.Value > 0 &&
            r.Label.Equals(label, StringComparison.OrdinalIgnoreCase) && r.Device.Contains(device, StringComparison.OrdinalIgnoreCase))
        .Select(r => (double?)r.Value).FirstOrDefault();

    static string Voltage(double? value) => value is > 0 and < 4 ? $"{value:0.000} В" : "—";
    static string Clock(double? value) => value is > 0 and < 100000 ? $"{value:0} МГц" : "—";

    public void Cpu(Dictionary<string,string> fields, bool hybrid)
    {
        string Peak(string prefix)
        {
            var peak = readings.Where(r => r.Maximum is > 0 and < 100000 && r.Device.StartsWith("CPU [#0]") &&
                Regex.IsMatch(r.Label, "^" + prefix + @" [0-9]+ Clock$", RegexOptions.IgnoreCase))
                .Max(r => (double?)r.Maximum);
            return Clock(peak);
        }
        if (hybrid)
        {
            fields["Макс. частота P-ядер"] = Peak("P-core");
            fields["Макс. частота E-ядер"] = Peak("E-core");
        }
        else fields["Макс. частота ядер"] = Peak("Core");
        fields["Напряжение ядра (Vcore)"] = Voltage(Find("Vcore") ?? Find("CPU Core Voltage"));
    }

    public void Gpu(Dictionary<string,string> fields, string model)
    {
        fields["Частота ядра"] = Clock(Find("GPU Clock", model));
        fields["Частота видеопамяти"] = Clock(Find("GPU Memory Clock", model));
        fields["Напряжение ядра"] = Voltage(Find("GPU Core Voltage", model));
    }

    // One DIMM reading by its HWiNFO label; the device name ends with the slot, e.g. "…Controller0-DIMMA2)".
    double? Dimm(string slot, string label) => slot == "—" ? null : Find(label, slot + ")");
    public string DimmVoltage(string slot, string rail) => Voltage(Dimm(slot, rail + " Voltage"));
    public string DimmTemperature(string slot) => Dimm(slot, "SPD Hub Temperature") is > 0 and < 150 and var t ? $"{t:0.#} °C" : "—";
    public string DimmPower(string slot) => Dimm(slot, "Total Power") is > 0 and < 100 and var w ? $"{w:0.##} Вт" : "—";

    // Everything HWiNFO shares about the trained memory timings, in the order they are usually quoted.
    public List<string[]> MemoryTimings()
    {
        double? Timing(string name) => Find(name, "Memory Timings");
        string Count(string name, string suffix = "") => Timing(name) is double value ? value.ToString("0") + suffix : "—";
        var clock = Timing("Memory Clock");
        return [
            ["Частота", clock is > 0 and < 100000 ? $"{clock:0} МГц · {2 * clock:0} MT/s" : "—"],
            ["Множитель", Timing("Memory Clock Ratio") is double ratio ? $"×{ratio:0.##}" : "—"],
            ["Gear", Count("Gear Mode")],
            ["CL", Count("Tcas")], ["tRCD", Count("Trcd")], ["tRP", Count("Trp")], ["tRAS", Count("Tras")],
            ["tRC", Count("Trc")], ["tRFC", Count("Trfc")], ["Command Rate", Count("Command Rate", "T")]
        ];
    }
}
