using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using Microsoft.Win32;
using Microsoft.Win32.SafeHandles;

/// <summary>
/// Thermalright AIO screen, USB 87AD:70DB (WinUSB, "USBLCDNew" bulk protocol).
/// Protocol from the trcc-linux port: 64-byte handshake, then frames = 64-byte header + JPEG/RGB565, in 16 KiB writes.
/// The panel falls back to its logo ~2-3 s after the last frame, so frames must keep coming.
/// </summary>
sealed class ThermalrightLcd : IDisposable
{
    const string Vid = "VID_87AD&PID_70DB";
    const byte EpOut = 0x01, EpIn = 0x81;
    static readonly byte[] Magic = [0x12, 0x34, 0x56, 0x78];

    readonly SafeFileHandle file;
    readonly IntPtr usb;
    public int Pm { get; private set; }
    public int Sub { get; private set; }
    public int Width { get; private set; } = 480;
    public int Height { get; private set; } = 480;
    public bool Jpeg => Pm is not (32 or 50);

    ThermalrightLcd(SafeFileHandle file, IntPtr usb) { this.file = file; this.usb = usb; }

    /// <summary>Opens the first connected screen, or returns null if there is none.</summary>
    public static ThermalrightLcd? Open()
    {
        foreach (var path in DevicePaths())
        {
            var f = CreateFile(path, 0xC0000000 /* GENERIC_READ|WRITE */, 3, IntPtr.Zero, 3 /* OPEN_EXISTING */, 0x40000080 /* OVERLAPPED|NORMAL */, IntPtr.Zero);
            if (f.IsInvalid) continue;
            if (!WinUsb_Initialize(f, out var h)) { f.Dispose(); continue; }
            var lcd = new ThermalrightLcd(f, h);
            try { lcd.Handshake(); return lcd; }
            catch { lcd.Dispose(); }
        }
        return null;
    }

    static IEnumerable<string> DevicePaths()
    {
        using var root = Registry.LocalMachine.OpenSubKey($@"SYSTEM\CurrentControlSet\Enum\USB\{Vid}");
        if (root is null) yield break;
        foreach (var serial in root.GetSubKeyNames())
        {
            using var p = root.OpenSubKey($@"{serial}\Device Parameters");
            var guids = p?.GetValue("DeviceInterfaceGUIDs") as string[] ?? (p?.GetValue("DeviceInterfaceGUID") is string g ? [g] : []);
            foreach (var guid in guids) yield return $@"\\?\usb#{Vid.ToLowerInvariant()}#{serial}#{guid}";
        }
    }

    void Handshake()
    {
        foreach (var ep in new[] { EpOut, EpIn }) { uint t = 1000; WinUsb_SetPipePolicy(usb, ep, 3 /* PIPE_TRANSFER_TIMEOUT */, 4, ref t); }
        var req = new byte[64]; Magic.CopyTo(req, 0); req[56] = 1;
        Write(req);
        var resp = new byte[1024];
        if (!WinUsb_ReadPipe(usb, EpIn, resp, (uint)resp.Length, out var n, IntPtr.Zero)) throw new IOException($"экран не ответил ({Marshal.GetLastWin32Error()})");
        if (n < 41 || resp[24] == 0) throw new IOException("экран ответил непонятно");
        Pm = resp[24]; Sub = resp[36];
        (Width, Height) = Resolution(Pm, Sub);
        uint t2 = 5000; WinUsb_SetPipePolicy(usb, EpOut, 3, 4, ref t2);
    }

    /// <summary>Panel size by model byte (table from trcc-linux core/protocol.py); unknown models are 480x480.</summary>
    public static (int W, int H) Resolution(int pm, int sub) => pm switch
    {
        5 or 50 => (320, 240),
        7 or 14 => (640, 480),
        32 => (320, 320),
        9 or 11 or 20 => (854, 480),
        12 => (800, 480),
        10 or 16 => (960, 540),
        13 or 17 or 18 => (960, 320),
        15 => (640, 172),
        63 or 64 => (1600, 720),
        65 or 66 => (1920, 462),
        68 => (1280, 480),
        69 => (1920, 440),
        1 when sub == 48 => (1600, 720),
        1 when sub == 49 => (1920, 462),
        _ => (480, 480),
    };

    /// <summary>Header for one frame: magic, cmd (2 = JPEG, 3 = RGB565), size, 2 at 56, payload length at 60.</summary>
    public byte[] Frame(byte[] payload)
    {
        var f = new byte[64 + payload.Length];
        Magic.CopyTo(f, 0);
        BitConverter.TryWriteBytes(f.AsSpan(4), Jpeg ? 2 : 3);
        BitConverter.TryWriteBytes(f.AsSpan(8), Width);
        BitConverter.TryWriteBytes(f.AsSpan(12), Height);
        BitConverter.TryWriteBytes(f.AsSpan(56), 2);
        BitConverter.TryWriteBytes(f.AsSpan(60), payload.Length);
        payload.CopyTo(f, 64);
        return f;
    }

    public void Write(byte[] data)
    {
        for (int off = 0; off < data.Length; off += 16384)
        {
            var len = Math.Min(16384, data.Length - off);
            if (!WinUsb_WritePipe(usb, EpOut, in data[off], (uint)len, out var n, IntPtr.Zero) || n < len)
                throw new IOException($"экран не принял кадр ({Marshal.GetLastWin32Error()})");
        }
        if (data.Length > 0 && data.Length % 512 == 0) WinUsb_WritePipe(usb, EpOut, in data[0], 0, out _, IntPtr.Zero); // zero-length packet ends the transfer
    }

    public void Dispose() { WinUsb_Free(usb); file.Dispose(); }

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern SafeFileHandle CreateFile(string name, uint access, uint share, IntPtr sec, uint disposition, uint flags, IntPtr template);
    [DllImport("winusb.dll", SetLastError = true)] static extern bool WinUsb_Initialize(SafeFileHandle device, out IntPtr handle);
    [DllImport("winusb.dll", SetLastError = true)] static extern bool WinUsb_Free(IntPtr handle);
    [DllImport("winusb.dll", SetLastError = true)] static extern bool WinUsb_SetPipePolicy(IntPtr h, byte pipe, uint policy, uint len, ref uint value);
    // Synchronous call: pin the first byte of the chunk instead of allocating a copy.
    [DllImport("winusb.dll", SetLastError = true)] static extern bool WinUsb_WritePipe(IntPtr h, byte pipe, in byte buf, uint len, out uint sent, IntPtr overlapped);
    [DllImport("winusb.dll", SetLastError = true)] static extern bool WinUsb_ReadPipe(IntPtr h, byte pipe, byte[] buf, uint len, out uint read, IntPtr overlapped);
}

/// <summary>
/// Background thread that keeps the screen fed: plays lcd\&lt;id&gt;.zt in a loop, resends even static images
/// (the panel drops to its logo without frames), reconnects when the cable/device comes back.
/// </summary>
sealed class LcdPlayer : IDisposable
{
    const int KeepAliveMs = 700; // panel returns to its logo after about 2–3 seconds
    public static readonly string Dir = Path.Combine(AppContext.BaseDirectory, "lcd");
    readonly object gate = new();
    readonly Thread thread;
    string? media;
    LcdLayout? layout;
    volatile PanelData data = new();
    public PanelData Data
    {
        get => data;
        set
        {
            lock (gate)
            {
                if (data == value) return;
                bool wake = layout != null && (!SameContent(data, value) || data.Sky != value.Sky);
                data = value;
                if (wake) Monitor.PulseAll(gate);
            }
        }
    }
    int version;
    bool stop;

    public (int W, int H)? Size { get; private set; } // null = no screen
    public string? Error { get; private set; }
    public string? Current { get { lock (gate) return media; } }
    public event Action? Changed;                       // raised on the player thread

    bool bounce;
    double speed = 1;

    public LcdPlayer()
    {
        thread = new Thread(Run) { IsBackground = true, Name = "LCD" };
        thread.Start();
    }

    /// <param name="bounce">play 0→N→0 instead of 0→N, 0→N: no jump at the loop point</param>
    /// <param name="speed">2 = twice as fast: frame delays are divided by it</param>
    public void Play(string? id, bool bounce = false, double speed = 1, LcdLayout? design = null)
    {
        lock (gate) { media = id; layout = design; WeatherColor = 0; this.bounce = bounce; this.speed = Math.Clamp(speed, 0.25, 4); version++; Error = null; Monitor.PulseAll(gate); }
    }

    /// <summary>1 2 3 4 → 1 2 3 4 3 2 (ends are not doubled, so the turn is smooth).</summary>
    public static T[] PingPong<T>(T[] f) => f.Length > 2 ? [.. f, .. f[1..^1].Reverse()] : f;

    int rotation;
    /// <summary>Clockwise, 0/90/180/270: for an AIO mounted turned. Frames are re-rendered when it changes.</summary>
    public int Rotation
    {
        get { lock (gate) return rotation; }
        set { lock (gate) { rotation = value; version++; Monitor.PulseAll(gate); } }
    }

    static readonly ImageCodecInfo JpegCodec = ImageCodecInfo.GetImageEncoders().First(c => c.FormatID == ImageFormat.Jpeg.Guid);

    /// <summary>Rotates a JPEG frame and fits it into w×h (black bars when 90/270 changes the aspect).</summary>
    public static byte[] Rotate(byte[] jpeg, int deg, int w, int h)
    {
        using var src = new Bitmap(new MemoryStream(jpeg));
        using var dst = new Bitmap(w, h);
        using (var g = Graphics.FromImage(dst))
        {
            g.Clear(Color.Black);
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.TranslateTransform(w / 2f, h / 2f);
            g.RotateTransform(deg);
            float sw = src.Width, sh = src.Height;
            var k = deg % 180 == 0 ? Math.Min(w / sw, h / sh) : Math.Min(w / sh, h / sw);
            g.ScaleTransform(k, k);
            g.DrawImage(src, -sw / 2, -sh / 2, sw, sh);
        }
        using var ms = new MemoryStream();
        using var q = new EncoderParameters(1) { Param = { [0] = new EncoderParameter(Encoder.Quality, 90L) } };
        dst.Save(ms, JpegCodec, q);
        return ms.ToArray();
    }

    bool Wait(int ms, int v) { lock (gate) { if (!stop && v == version) Monitor.Wait(gate, Math.Max(ms, 0)); return !stop && v == version; } }

    void Set((int, int)? size, string? error)
    {
        if (Size == size && Error == error) return;
        (Size, Error) = (size, error);
        Changed?.Invoke();
    }

    void Run()
    {
        ThermalrightLcd? lcd = null;
        while (true)
        {
            string? id; int v;
            LcdLayout? scene;
            lock (gate) { if (stop) break; (id, v, scene) = (media, version, layout); }
            try
            {
                lcd ??= ThermalrightLcd.Open();
                if (lcd is null) { Set(null, null); Wait(3000, v); continue; }
                // shortcut: RGB565 panels (PM 32/50) are not handled, only JPEG ones like the user's PM 5; add a JPEG->RGB565 step if one shows up.
                if (!lcd.Jpeg) { Set(null, $"модель экрана {lcd.Pm} не поддерживается"); Wait(10_000, v); continue; }
                Set((lcd.Width, lcd.Height), Error);
                if (scene != null)
                {
                    try { ShowDesign(lcd, scene, v); }
                    catch (Exception e) when (e is not IOException || e is FileNotFoundException)
                    {
                        Set(Size, "Оформление. " + e.Message);
                        Wait(5000, v);
                    }
                    continue;
                }
                lastDesignFrame = null;
                if (id is null) { Wait(1000, v); continue; } // nothing chosen: the panel shows its own logo

                (byte[] Packet, int DelayMs)[] frames;
                try
                {
                    var deg = Rotation;
                    // Prepare once. Repeats and reverse playback reuse the same USB packets.
                    frames = Zt.Read(Path.Combine(Dir, id + ".zt"), jpeg =>
                        lcd.Frame(deg == 0 ? jpeg : Rotate(jpeg, deg, lcd.Width, lcd.Height)));
                    bool pp; double sp; lock (gate) (pp, sp) = (bounce, speed);
                    if (pp) frames = PingPong(frames);
                    if (sp != 1)
                        for (int i = 0; i < frames.Length; i++)
                            frames[i].DelayMs = Math.Max(10, (int)(frames[i].DelayMs / sp));
                }
                catch (Exception e)
                {
                    lock (gate) if (v == version) media = null;
                    Set(Size, "файл не открывается: " + e.Message);
                    continue;
                }
                for (int i = 0; ; i = (i + 1) % frames.Length)
                {
                    var frame = frames[i].Packet;
                    long until = Environment.TickCount64 + frames[i].DelayMs;
                    do lcd.Write(frame);
                    while (Wait((int)Math.Min(KeepAliveMs, until - Environment.TickCount64), v) && Environment.TickCount64 < until);
                    lock (gate) if (stop || v != version) break;
                }
            }
            catch
            {
                lcd?.Dispose(); lcd = null; // unplugged or busy (TRCC running?): retry
                Set(null, null);
                Wait(2000, v);
            }
        }
        lcd?.Dispose();
    }

    public sealed record PreviewFrame(byte[] Jpeg, bool UpsideDown);
    volatile PreviewFrame? lastDesignFrame;
    public volatile bool MatchWeather;
    public volatile int WeatherColor;
    // A timeline event can change timestamps without moving the progress bar a single pixel.
    static bool SameContent(PanelData? a, PanelData b) => a != null &&
        a.Track == b.Track && a.Artist == b.Artist && a.Art == b.Art && a.Weather == b.Weather;
    public PreviewFrame? DesignFrame => lastDesignFrame;
    void ShowDesign(ThermalrightLcd panel, LcdLayout scene, int v)
    {
        using var renderer = new PanelRenderer(scene, live: true);
        if (lastDesignFrame is { } prior) renderer.TransitionFrom(prior.Jpeg, prior.UpsideDown);
        var frames = scene.BuiltIn ? null : Zt.Read(Path.Combine(Dir, scene.Background + ".zt"));
        int deg = Rotation, index = 0;
        bool nativeSize = panel.Width == 320 && panel.Height == 240;
        bool upsideDown = nativeSize && deg == 180;
        long next = 0;
        byte[]? packet = null;
        PanelData? previous = null;
        int minute = -1, progress = -1, weatherIndex = -1;
        var clock = scene.Has("clock");
        int delay;
        do
        {
            long ms = Environment.TickCount64;
            var data = Data;
            var now = DateTime.Now;
            int bar = (int)(PanelRenderer.Fraction(data) * 217);
            int weather = scene.BuiltIn && scene.Atmosphere ? PanelRenderer.WeatherIndex(data.Sky, now) : -1;
            int weatherDelay = PanelRenderer.WeatherDelay(weather);
            bool animate = weatherDelay > 0 || scene.BuiltIn && !scene.Atmosphere || frames?.Length > 1;
            if (packet == null || renderer.Fading || !SameContent(previous, data) || clock && minute != now.Minute || bar != progress || animate && ms >= next
                || weather != weatherIndex || weather >= 0 && renderer.MatchLighting != MatchWeather)
            {
                if (weather != weatherIndex) next = ms;
                weatherIndex = weather;
                renderer.MatchLighting = MatchWeather;
                var jpeg = renderer.Draw(data, now, frames?[index].Jpeg, upsideDown);
                lastDesignFrame = new(jpeg, upsideDown);
                if (!nativeSize || deg is 90 or 270) jpeg = Rotate(jpeg, deg, panel.Width, panel.Height);
                packet = panel.Frame(jpeg);
                if (ms >= next)
                {
                    next = ms + (weatherDelay > 0 ? weatherDelay : frames == null ? 500 : frames[index].DelayMs);
                    if (frames != null) index = (index + 1) % frames.Length;
                }
                previous = data; minute = now.Minute; progress = bar;
            }
            lock (gate)
            {
                if (stop || v != version) return;
                WeatherColor = renderer.MatchLighting && MatchWeather ? renderer.Accent : 0;
            }
            panel.Write(packet);
            delay = animate ? (int)Math.Clamp(next - Environment.TickCount64, 16, KeepAliveMs) : KeepAliveMs;
            if (renderer.Fading) delay = Math.Min(delay, 150);
            else if (data.PlayingSince != 0 && data.Duration > 0)
                delay = Math.Min(delay, (int)Math.Clamp(data.Duration / 217, 150, KeepAliveMs));
        } while (Wait(delay, v));
    }

    public void Dispose()
    {
        lock (gate) { stop = true; Monitor.PulseAll(gate); }
        thread.Join(2000);
    }
}

/// <summary>TRCC ".zt" animation: 0xDC, int32 n, n x int32 end time (ms), then n x (int32 length + JPEG).</summary>
static class Zt
{
    public static (byte[] Jpeg, int DelayMs)[] Read(string path, Func<byte[],byte[]>? prepare = null)
    {
        using var stream = File.OpenRead(path);
        using var reader = new BinaryReader(stream);
        long remaining = stream.Length;
        if (remaining < 5 || reader.ReadByte() != 0xDC) throw new FormatException("не .zt файл");
        int n = reader.ReadInt32(), prev = 0;
        if (n <= 0 || n > 100_000 || 5 + n * 4 > remaining) throw new FormatException("битый .zt файл");
        remaining -= 5 + n * 4;
        var frames = new (byte[], int)[n];
        for (int i = 0; i < n; i++)
        {
            int end = reader.ReadInt32();
            frames[i].Item2 = Math.Clamp(end - prev, 10, 10_000);
            prev = end;
        }
        for (int i = 0; i < n; i++)
        {
            if (remaining < 4) throw new FormatException("битый .zt файл");
            int len = reader.ReadInt32();
            if (len <= 0 || len > remaining - 4) throw new FormatException("битый .zt файл");
            remaining -= 4L + len;
            var jpeg = new byte[len];
            stream.ReadExactly(jpeg);
            frames[i].Item1 = prepare == null ? jpeg : prepare(jpeg);
        }
        return frames;
    }

    public static void Write(string path, IReadOnlyList<(byte[] Jpeg, int DelayMs)> frames)
    {
        using var w = new BinaryWriter(File.Create(path));
        w.Write((byte)0xDC); w.Write(frames.Count);
        int t = 0;
        foreach (var f in frames) w.Write(t += f.DelayMs);
        foreach (var f in frames) { w.Write(f.Jpeg.Length); w.Write(f.Jpeg); }
    }
}
