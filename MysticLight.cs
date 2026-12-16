using HidSharp;

/// <param name="HasColor">effect uses the chosen color</param>
/// <param name="HasRainbow">effect can run in rainbow colors (when it has no color, it always does)</param>
record Effect(string Name, byte Code, bool HasColor, bool HasRainbow, bool HasSpeed)
{
    public override string ToString() => Name;
}

// MSI Mystic Light, 185-byte feature report 0x52, board MEG Z790 ACE (USB 1462:7D86).
// Layout, effect codes and rules taken from OpenRGB MSIMotherboard185Controller (GPL-2.0-or-later).
static class MysticLight
{
    public const int Vid = 0x1462, Pid = 0x7D86, ReportId = 0x52, ReportLen = 185, SaveByte = 184;
    // Board state right before our last write: "Вернуть предыдущее" writes it back (and so can toggle back and forth).
    static readonly string PreviousPath = Path.Combine(AppContext.BaseDirectory, "rgb-previous.bin");

    // The effects OpenRGB enables for 185-byte boards.
    public static readonly Effect[] Effects =
    [
        new("Статичный",               1,  true,  false, false),
        new("Дыхание",                 2,  true,  false, true),
        new("Мигание",                 3,  true,  true,  true),
        new("Двойное мигание",         4,  true,  true,  true),
        new("Молния",                  5,  true,  false, true),
        new("Метеор",                  7,  true,  true,  true),
        new("Двойной метеор",          17, false, true,  true),
        new("Цветное кольцо",          15, false, true,  true),
        new("Кольцо, двойное мигание", 35, false, true,  true),
        new("Планеты",                 16, false, true,  true),
        new("Энергия",                 18, false, true,  true),
        new("Моргание",                19, true,  true,  true),
        new("Часы",                    20, false, true,  true),
        new("Цветной пульс",           21, true,  true,  true),
        new("Смена цвета",             22, false, true,  true),
        new("Цветная волна",           23, true,  true,  true),
        new("Бегущие огни",            24, true,  false, true),
        new("Радужная волна",          26, false, true,  true),
        new("Радужное мигание",        29, false, true,  true),
        new("Визор",                   27, true,  true,  true),
        new("Стек",                    36, true,  true,  true),
        new("Огонь",                   38, false, true,  true),
        new("Выключено",               0,  false, false, false),
    ];

    // JRGB1, JPIPE1, JPIPE2, JRAINBOW1, JRAINBOW2, JRAINBOW3 (OpenRGB zones_set16); 10 bytes each:
    // effect, R, G, B, speed|brightness, R2, G2, B2, colorFlags, padding.
    static readonly int[] Zones = [1, 11, 21, 31, 42, 53];
    const int OnBoard = 74; // this board has no own onboard LEDs; the block is the sync master for the zones above
    const byte Lightning = 5, CustomColor = 0x80, SyncOnboard = 0x01, SyncPipes = 0x30, SyncJrgb = 0x80;

    /// <param name="speed">0 slow, 1 medium, 2 fast</param>
    /// <param name="brightness">0..10 (×10 %)</param>
    public static void Apply(Effect fx, int speed, int brightness, (byte R, byte G, byte B) color, bool rainbow) =>
        Write(p => SetEffect(p, fx, speed, brightness, color, rainbow));

    /// <summary>
    /// Temporary look (temperature color, night off): not saved to the board's flash and not remembered for "Вернуть",
    /// so frequent writes don't wear the flash and the user's own setting comes back after a power cycle.
    /// </summary>
    public static void ApplyLive(Effect fx, int speed, int brightness, (byte R, byte G, byte B) color, bool rainbow) =>
        Write(p => SetEffect(p, fx, speed, brightness, color, rainbow), persist: false);

    /// <summary>The board's current report (to put it back later with <see cref="WriteLive"/>).</summary>
    public static byte[] Read()
    {
        byte[]? copy = null;
        Write(p => copy = p[..ReportLen], persist: false); // writes the same state back: harmless
        return copy!;
    }

    public static void WriteLive(byte[] report) => Write(p => report.CopyTo(p, 0), persist: false);

    public static Effect Fx(byte code) => Effects.First(e => e.Code == code);

    /// <summary>Back to the state the board had before the last write.</summary>
    public static void Undo()
    {
        if (!File.Exists(PreviousPath)) throw new Exception("пока нечего возвращать");
        var saved = File.ReadAllBytes(PreviousPath); // read before Write() overwrites it with the current state
        if (saved.Length != ReportLen || saved[0] != ReportId) throw new Exception("сохранённое состояние битое, не восстанавливаю");
        Write(p => saved.CopyTo(p, 0));
    }

    /// <summary>One effect on every zone. Edits the report read from the board in place.</summary>
    public static void SetEffect(byte[] p, Effect fx, int speed, int brightness, (byte R, byte G, byte B) color, bool rainbow)
    {
        rainbow = fx.HasRainbow && (rainbow || !fx.HasColor);
        var (r, g, b) = color;
        var speedBright = (byte)((Math.Clamp(brightness, 0, 10) << 2) | (fx.HasSpeed ? Math.Clamp(speed, 0, 2) : 1));

        foreach (var z in Zones)
        {
            p[z] = fx.Code;
            p[z + 1] = r; p[z + 2] = g; p[z + 3] = b;
            p[z + 4] = speedBright;
            p[z + 5] = r; p[z + 6] = g; p[z + 7] = b;
            p[z + 8] = (byte)(rainbow ? p[z + 8] & ~CustomColor : p[z + 8] | CustomColor);
        }

        // The JRAINBOW headers follow the master (its flags 0x0E), so the ARGB fans show the master's look,
        // not their own zone's. Mirror the whole look (effect, colors, speed, brightness, rainbow),
        // preserving the master's own zone flags.
        p.AsSpan(Zones[0], 8).CopyTo(p.AsSpan(OnBoard, 8));
        p[OnBoard + 8] = (byte)(rainbow ? p[OnBoard + 8] & ~CustomColor : p[OnBoard + 8] | CustomColor);
        bool sync = fx.Code > Lightning;
        p[OnBoard + 4] = (byte)(sync ? p[OnBoard + 4] | SyncJrgb : p[OnBoard + 4] & ~SyncJrgb);
        p[OnBoard + 8] = (byte)((sync ? p[OnBoard + 8] | SyncPipes : p[OnBoard + 8] & ~SyncPipes) | SyncOnboard);
    }

    static void Write(Action<byte[]> edit, bool persist = true)
    {
        var dev = DeviceList.Local.GetHidDeviceOrNull(Vid, Pid) ?? throw new Exception("контроллер Mystic Light 1462:7D86 не найден");
        var len = dev.GetMaxFeatureReportLength();
        if (len < ReportLen) throw new Exception($"неожиданная длина отчёта {len}, ничего не трогаю");

        using var hid = dev.Open();
        var current = new byte[len];
        current[0] = ReportId;
        hid.GetFeature(current);
        if (persist) File.WriteAllBytes(PreviousPath, current[..ReportLen]);

        var next = (byte[])current.Clone();
        edit(next);
        if (!persist)
        {
            next[SaveByte] = 0;
            hid.SetFeature(next);
            return;
        }
        // Like MSI's own app: send the old state, then the new one; save flag = keep it in the board's flash.
        current[SaveByte] = next[SaveByte] = 1;
        hid.SetFeature(current);
        hid.SetFeature(next);
    }
}
