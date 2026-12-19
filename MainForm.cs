using System.IO.Compression;
using System.Reflection;
using System.Runtime.InteropServices;
using Microsoft.Win32;
using System.Security.Principal;
using System.Text.Json;
using LibreHardwareMonitor.Hardware;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

/// <summary>Window + tray. Hardware lives here; the look lives in wwwroot/index.html (WebView2).</summary>
sealed partial class MainForm : Form
{
    const float PumpMin = 50;   // a water pump must never run slow, whatever the preset or curve says
    static bool IsPump(ISensor control) => control.Name.Contains("Pump", StringComparison.OrdinalIgnoreCase);
    static readonly string ConfigPath = Path.Combine(AppContext.BaseDirectory, "config.json");
    static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web) { WriteIndented = true };

    // Built-in presets; the user's own saved profiles come on top of these (Config.Profiles).
    static readonly (string Id, string Name, string Hint, Func<int, string?> Curve)[] Presets =
    [
        ("silent", "Тихий", "Почти не слышно", _ => "40:25 60:35 75:60 85:100"),
        ("balance", "Баланс", "Тихо в простое, бодро в нагрузке", _ => "35:35 55:50 70:75 80:100"),
        ("max", "Максимум", "Все кулеры на 100 %", _ => "0:100"),
        ("bios", "BIOS", "Управляет сама плата", _ => null),
    ];

    sealed class Fan
    {
        public required ISensor Control;
        public ISensor? Rpm;
        public string Mode = "bios"; // "bios" | "curve"
        public string Sensor = ""; // always the CPU package temperature (set at start); saved rules' sensor is ignored
        public string Curve = "40:30 60:45 75:70 85:100";
        string? parsedText;
        float[][]? points;
        public float[][] Points()
        {
            if (points == null || parsedText != Curve)
            {
                points = global::Curve.Parse(Curve);
                parsedText = Curve;
            }
            return points;
        }
        public string? Error;
    }

    // GPU control stays in MSI Afterburner. ReadMonitor adds the GPU and the DIMMs later, for their temperatures only.
    readonly Computer pc = new() { IsMotherboardEnabled = true, IsCpuEnabled = true, IsGpuEnabled = false };
    WebView2? web; // only while the window is open: in the tray it is unloaded (~400 MB of browser processes)
    readonly System.Windows.Forms.Timer timer = new() { Interval = 2000 };
    readonly NotifyIcon tray = new() { Text = "Pulse" };
    readonly bool admin = new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator);
    readonly List<ISensor> temps = [];
    readonly List<Fan> fans = [];
    string? preset;
    RgbState? rgb, rgbPrev;
    List<FanProfile> profiles = [];
    LcdPlayer? lcd;
    List<LcdItem> lcdItems = [];
    string? lcdStart; // what the screen showed last time
    int lcdRotation;
    readonly List<(byte[] Jpeg, int DelayMs)> lcdUpload = []; // frames of a file being added, sent one by one from the UI
    string? fatal;  // set once fan control has been stopped for good
    string? notice; // one-time message for the UI
    bool exiting;

    readonly bool startHidden;
    bool autostart = true; // on unless the user turned it off

    NightMode night = new(); // Preserve legacy schedule data for older versions only.
    bool darkLock = true, locked, asleep; // lights off while the PC is locked or sleeping
    bool rgbDark, lcdDark;                 // what is switched off right now
    string? lcdBeforeDark;                 // screen item to bring back when it lights up again
    readonly Smoother cpuAverage = new(10_000);
    ISensor? cpuSensor;
    float? gpuTemp, vramTemp, ramTemp; // side-panel readouts, see ReadMonitor
    int monitorBusy;
    TempRgb tempRgb = new();
    bool weatherRgb;
    int appliedAccent;
    bool WeatherScene => design is { Enabled: true, Home: { BuiltIn: true, Atmosphere: true } };
    void SetWeatherRgb(bool enabled)
    {
        weatherRgb = enabled;
        if (lcd != null) lcd.MatchWeather = enabled;
    }
    (byte, byte, byte)? liveColor; // last temperature color written to the board
    byte[]? rgbBoot;               // board lighting at app start, for when no look was ever applied here
    string? autoError;             // last temperature-color error, shown once
    bool checking;                 // fan check running: Tick leaves the fans alone
    object? fanCheck;              // last fan check results for the UI
    Dictionary<string, int?> checkMin = []; // fan id → lowest % it still turns at (null = empty header), from the last full check

    public MainForm(bool startHidden = false)
    {
        this.startHidden = startHidden;
        if (startHidden) WindowState = FormWindowState.Minimized; // no flash at logon; OnShown hides it to the tray
        Text = "Pulse";
        Size = new Size(1280, 860);
        MinimumSize = new Size(1000, 680);
        StartPosition = FormStartPosition.CenterScreen;
        BackColor = Color.FromArgb(10, 11, 18);
        var iconPath = Path.Combine(AppContext.BaseDirectory, "app.ico");
        Icon = tray.Icon = File.Exists(iconPath) ? new Icon(iconPath) : SystemIcons.Application;

        tray.ContextMenuStrip = new ContextMenuStrip { Renderer = new DarkMenu(), ShowImageMargin = false, ShowCheckMargin = true };
        tray.ContextMenuStrip.Opening += (_, _) => BuildTrayMenu();
        tray.DoubleClick += (_, _) => ShowFromTray();

        // Start WebView2 initialization while hardware discovery runs. Navigation
        // resumes on the UI thread after the form has finished construction.
        if (!startHidden) LoadWeb();
        LoadHardware();
        BuildTrayMenu();
        tray.Visible = true;
        try { rgbBoot = MysticLight.Read(); } catch { /* no lighting controller: temperature color just won't work */ }
        Directory.CreateDirectory(LcdPlayer.Dir);
        lcd = new LcdPlayer { Rotation = lcdRotation, MatchWeather = weatherRgb };
        LcdShow(lcdStart);
        lcd.Changed += () => { if (IsHandleCreated) BeginInvoke(() => { SyncDesign(); SendInit(); }); };
        Shown += (_, _) =>
        {
            try { SyncDesign(); }
            catch (Exception e) { notice ??= e.Message; }
        };
        if (admin)
        {
            var enabled = autostart;
            startupRefresh = Task.Run(() => Autostart.Set(enabled));
            Shown += async (_, _) =>
            {
                try { await startupRefresh; }
                catch (Exception e) { if (!IsDisposed) { notice ??= e.Message; Toast(e.Message, true); } }
            };
        }
        try { programs.Load(); }
        catch (Exception e) { notice ??= "Профили программ. " + e.Message; }
        timer.Tick += (_, _) => Tick();
        timer.Start();
        SystemEvents.SessionSwitch += OnSession;
        SystemEvents.PowerModeChanged += OnPower;
    }

    readonly Task startupRefresh = Task.CompletedTask;

    void SetAutostart(bool enabled)
    {
        // An immediate settings change must take precedence over startup refresh.
        if (!startupRefresh.IsCompleted)
            try { startupRefresh.GetAwaiter().GetResult(); } catch { /* reported by Shown */ }
        Autostart.Set(enabled);
    }

    protected override void OnShown(EventArgs e)
    {
        base.OnShown(e);
        if (startHidden) Hide();
    }

    protected override void OnVisibleChanged(EventArgs e)
    {
        base.OnVisibleChanged(e);
        if (!Visible && web is not null && !exiting) BeginInvoke(UnloadWeb);
    }

    void LoadWeb()
    {
        if (web is not null) return;
        web = new WebView2 { Dock = DockStyle.Fill, DefaultBackgroundColor = Color.FromArgb(10, 11, 18) };
        Controls.Add(web);
        InitWeb(web);
    }

    void UnloadWeb()
    {
        if (web is null || Visible) return;
        DropWeb();
    }

    int webRestarts;      // browser restarts in the current five minutes
    long webRestartsFrom;

    // The browser process can die on its own: RivaTuner's overlay hook (RTSSHooks64.dll) crashes it now and then a few
    // seconds after start, and the window stays empty. Start the interface again; if it keeps dying, say so and stop.
    async void RestartWeb(WebView2 failed, string reason)
    {
        if (failed != web || IsDisposed) return;
        DropWeb();
        long now = Environment.TickCount64;
        if (now - webRestartsFrom > 300_000) (webRestartsFrom, webRestarts) = (now, 0);
        if (++webRestarts > 3)
        {
            MessageBox.Show(this, "Не удалось запустить интерфейс (WebView2): " + reason, "Pulse");
            return;
        }
        await Task.Delay(500); // the dead browser still holds the data folder for a moment
        if (IsDisposed || web is not null || !Visible) return;
        notice ??= "Интерфейс перезапущен после сбоя WebView2";
        LoadWeb();
    }

    void DropWeb()
    {
        if (web is null) return;
        cleaning?.Cancel(); cleaning=null; candidates=[];
        lcdUpload.Clear();
        catalog = [];
        requestedIcons.Clear();
        ReleaseDiskIndex();
        Controls.Remove(web);
        web.Dispose(); // closes the browser processes; the next "Открыть" starts them again
        web = null;
    }

    /// <summary>Right-click menu: open, every fan profile (one click to switch), exit.</summary>
    void BuildTrayMenu()
    {
        var items = tray.ContextMenuStrip!.Items;
        items.Clear();
        items.Add("Открыть", null, (_, _) => ShowFromTray());
        items.Add(new ToolStripSeparator());
        if (fans.Count > 0)
        {
            foreach (var (id, name) in Presets.Where(p => p.Id != "bios").Select(p => (p.Id, p.Name)).Concat(profiles.Select(p => (p.Id, p.Name))))
                items.Add(new ToolStripMenuItem(name, null, (_, _) => TrayPreset(id)) { Checked = preset == id });
            items.Add(new ToolStripSeparator());
        }
        items.Add("Перезапустить Pulse", null, (_, _) => RestartPulse());
        items.Add(fans.Count > 0 ? "Выход (кулеры вернутся BIOS)" : "Выход", null, (_, _) => { exiting = true; Close(); });
    }

    public void RestartPulse()
    {
        if (exiting) return;
        try
        {
            Save();
            var start = new System.Diagnostics.ProcessStartInfo(Application.ExecutablePath)
            {
                WorkingDirectory = AppContext.BaseDirectory,
                ArgumentList = { "--after-exit", Environment.ProcessId.ToString() }
            };
            if (!Visible) start.ArgumentList.Add("--tray");
            using var child = System.Diagnostics.Process.Start(start) ?? throw new InvalidOperationException("Не удалось запустить Pulse");
        }
        catch (Exception error)
        {
            tray.ShowBalloonTip(4000, "Не удалось перезапустить Pulse", error.Message, ToolTipIcon.Error);
            return;
        }
        exiting = true;
        Close();
    }

    void TrayPreset(string id)
    {
        try
        {
            ApplyPreset(id);
            SendInit();
            Tick();
            tray.ShowBalloonTip(1500, "Pulse", "Профиль: " + PresetName(id), ToolTipIcon.None);
        }
        catch (Exception e) { tray.ShowBalloonTip(3000, "Pulse", e.Message, ToolTipIcon.Error); }
    }

    sealed class DarkMenu() : ToolStripProfessionalRenderer(new DarkColors())
    {
        protected override void OnRenderItemText(ToolStripItemTextRenderEventArgs e) { e.TextColor = Color.FromArgb(232, 234, 245); base.OnRenderItemText(e); }
        protected override void OnRenderItemCheck(ToolStripItemImageRenderEventArgs e)
        {
            var r = e.ImageRectangle; r.Inflate(-4, -4);
            using var b = new SolidBrush(Color.FromArgb(166, 77, 255));
            e.Graphics.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.AntiAlias;
            e.Graphics.FillEllipse(b, r.X + r.Width / 4f, r.Y + r.Height / 4f, r.Width / 2f, r.Height / 2f);
        }
    }

    sealed class DarkColors : ProfessionalColorTable
    {
        static readonly Color Bg = Color.FromArgb(22, 24, 34), Hover = Color.FromArgb(48, 40, 72), Line = Color.FromArgb(45, 48, 62);
        public override Color ToolStripDropDownBackground => Bg;
        public override Color ImageMarginGradientBegin => Bg;
        public override Color ImageMarginGradientMiddle => Bg;
        public override Color ImageMarginGradientEnd => Bg;
        public override Color MenuBorder => Line;
        public override Color MenuItemBorder => Hover;
        public override Color MenuItemSelected => Hover;
        public override Color SeparatorDark => Line;
        public override Color SeparatorLight => Bg;
        public override Color CheckBackground => Bg;
        public override Color CheckSelectedBackground => Hover;
        public override Color CheckPressedBackground => Hover;
    }

    protected override void OnHandleCreated(EventArgs e)
    {
        base.OnHandleCreated(e);
        int on = 1, caption = 0x00120B0A; // COLORREF of #0A0B12
        DwmSetWindowAttribute(Handle, 20, ref on, 4);      // dark title bar
        DwmSetWindowAttribute(Handle, 35, ref caption, 4); // caption color = app background
    }

    [DllImport("dwmapi.dll")] static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int value, int size);

    async void InitWeb(WebView2 web)
    {
        try
        {
            var env = await CoreWebView2Environment.CreateAsync(null, Path.Combine(AppContext.BaseDirectory, "WebView2Data"));
            await web.EnsureCoreWebView2Async(env);
            if (web != this.web) return; // hidden again while starting
            var cw = web.CoreWebView2;
            cw.Settings.AreDefaultContextMenusEnabled = false;
            cw.Settings.IsStatusBarEnabled = false;
            cw.Settings.IsZoomControlEnabled = false;
            cw.Settings.AreBrowserAcceleratorKeysEnabled = false;
#if !DEBUG
            cw.Settings.AreDevToolsEnabled = false;
#endif
            cw.SetVirtualHostNameToFolderMapping("app.local", Path.Combine(AppContext.BaseDirectory, "wwwroot"), CoreWebView2HostResourceAccessKind.DenyCors);
            cw.SetVirtualHostNameToFolderMapping("lcd.local", LcdPlayer.Dir, CoreWebView2HostResourceAccessKind.Allow); // thumbnails
            cw.WebMessageReceived += (_, e) =>
            {
                if (e.Source == "https://app.local/index.html") OnMessage(e.WebMessageAsJson);
            };
            cw.ProcessFailed += (_, e) =>
            {
                // Only a dead browser needs a new WebView2; it restarts its GPU and utility processes itself.
                if (e.ProcessFailedKind == CoreWebView2ProcessFailedKind.BrowserProcessExited && !IsDisposed)
                    BeginInvoke(() => RestartWeb(web, "процесс браузера завершился"));
            };
            cw.Navigate("https://app.local/index.html");
        }
        catch (Exception e)
        {
            RestartWeb(web, e.Message);
        }
    }

    void LoadHardware()
    {
        pc.Open();
        foreach (var h in AllHardware()) h.Update();
        chipBusy = BusyProbe(AllHardware());
        var sensors = AllHardware().SelectMany(h => h.Sensors).ToList();

        // Per-core temps are noise for a fan curve; package / max / board sensors are what matter.
        // Board inputs with no thermistor attached read about -40 °C (e.g. "PCIe x1", "M2 #1"): not real sensors.
        temps.AddRange(sensors.Where(s => s.SensorType == SensorType.Temperature
                                          && !s.Name.Contains("Distance to TjMax") && !s.Name.Contains("Core #")
                                          && !(s.Value <= -20)));
        cpuSensor = temps.FirstOrDefault(s => s.Name == "CPU Package") ?? temps.FirstOrDefault();

        foreach (var c in sensors.Where(s => s.SensorType == SensorType.Control && s.Control is not null))
            fans.Add(new Fan
            {
                Control = c,
                Rpm = c.Hardware.Sensors.FirstOrDefault(s => s.SensorType == SensorType.Fan && s.Index == c.Index),
                Sensor = cpuSensor?.Identifier.ToString() ?? "",
            });
        LoadConfig();
    }

    /// <summary>config.json → fans, profiles, lighting, screen. At start and after restoring a backup.</summary>
    void LoadConfig()
    {
        Config? saved = null;
        try { if (File.Exists(ConfigPath)) saved = JsonSerializer.Deserialize<Config>(File.ReadAllText(ConfigPath), Json); }
        catch (Exception e) { notice = "config.json не читается, включил «Баланс»: " + e.Message; }

        if (saved is null) { ApplyPreset("balance"); return; } // first run

        if (saved.IntervalMs >= 500) timer.Interval = saved.IntervalMs;
        preset = saved.Preset;
        (rgb, rgbPrev) = (saved.Rgb, saved.RgbPrev);
        profiles = [.. saved.Profiles ?? []];
        lcdItems = [.. (saved.LcdItems ?? []).Where(i => File.Exists(Path.Combine(LcdPlayer.Dir, i.Id + ".zt")))];
        lcdStart = lcdItems.Any(i => i.Id == saved.LcdMedia) ? saved.LcdMedia : null;
        lcdRotation = saved.LcdRotation is 90 or 180 or 270 ? saved.LcdRotation : 0;
        autostart = saved.Autostart;
        night = saved.Night ?? new();
        tempRgb = saved.TempColor ?? new();
        SetWeatherRgb(saved.WeatherRgb);
        layouts.Clear();
        foreach (var (name, entry) in saved.Layouts ?? [])
        {
            try { entry.Home.Validate(lcdItems); layouts[name] = entry; }
            catch { notice = "Один из макетов недоступен."; }
        }
        design = saved.Design;
        if (design != null)
        {
            try
            {
                // Keep the main layout from earlier versions without the retired widgets.
                var home = design.Home;
                home = home with { Widgets = home.Widgets.Where(w => w.Kind is not ("game" or "sensors")).ToArray() };
                home.Validate(lcdItems);
                design = design with { Home = home };
            }
            catch { design = null; notice = "Проверьте фон оформления экрана."; }
        }
        darkLock = saved.DarkWhenLocked;
        ApplyRules(saved.Fans);
    }

    /// <summary>Settings + screen library into one zip, e.g. before reinstalling Windows.</summary>
    void Backup()
    {
        using var dlg = new SaveFileDialog { Filter = "Копия Pulse (*.zip)|*.zip", FileName = $"Pulse {DateTime.Now:yyyy-MM-dd}.zip" };
        if (dlg.ShowDialog(this) != DialogResult.OK) return;
        Save();
        using (var zip = new ZipArchive(File.Create(dlg.FileName), ZipArchiveMode.Create))
        {
            zip.CreateEntryFromFile(ConfigPath, "config.json");
            foreach (var it in lcdItems)
                foreach (var ext in new[] { ".zt", ".png" })
                    if (Path.Combine(LcdPlayer.Dir, it.Id + ext) is var p && File.Exists(p))
                        zip.CreateEntryFromFile(p, "lcd/" + it.Id + ext, CompressionLevel.NoCompression); // JPEG frames don't shrink
        }
        Toast($"Копия сохранена: {Path.GetFileName(dlg.FileName)} · {new FileInfo(dlg.FileName).Length / 1024 / 1024.0:0.#} МБ");
    }

    /// <summary>Replaces the settings with a backup and applies them now; screen files from it are added to the library.</summary>
    void Restore()
    {
        using var dlg = new OpenFileDialog { Filter = "Копия Pulse или RgbFanControl (*.zip)|*.zip" };
        if (dlg.ShowDialog(this) != DialogResult.OK) return;
        using var zip = ZipFile.OpenRead(dlg.FileName);
        var entry = zip.GetEntry("config.json") ?? throw new FormatException("это не копия Pulse: в архиве нет config.json");
        string json;
        using (var r = new StreamReader(entry.Open())) json = r.ReadToEnd();
        _ = JsonSerializer.Deserialize<Config>(json, Json) ?? throw new FormatException("config.json в копии пустой");
        // Only flat lcd/<name>.zt|.png: nothing in the archive may write outside the screen folder.
        foreach (var e in zip.Entries.Where(e => e.FullName == "lcd/" + e.Name && (e.Name.EndsWith(".zt") || e.Name.EndsWith(".png"))))
            e.ExtractToFile(Path.Combine(LcdPlayer.Dir, e.Name), overwrite: true);
        File.WriteAllText(ConfigPath, json);

        StopDesign();
        LoadConfig();
        lcd!.Rotation = lcdRotation;
        if (lcdDark) lcdBeforeDark = lcdStart; else LcdShow(lcdStart);
        Darkness();
        SyncDesign();
        if (!rgbDark) RestoreRgbLook();
        if (admin) SetAutostart(autostart);
        Save(); SendInit(); BuildTrayMenu(); Tick();
        Toast("Настройки восстановлены из " + Path.GetFileName(dlg.FileName));
    }

    /// <summary>Fans with a rule run on its curve, all others go back to BIOS. Profiles pass pump: false — only its own card sets the pump.</summary>
    void ApplyRules(FanRule[] rules, bool pump = true)
    {
        foreach (var f in fans)
        {
            if (!pump && IsPump(f.Control)) continue;
            f.Error = null;
            if (rules.FirstOrDefault(r => r.Control == f.Control.Identifier.ToString()) is { } rule)
            {
                f.Mode = "curve";
                f.Curve = IsPump(f.Control) ? PumpCurve(rule.Curve) : rule.Curve;
            }
            else f.Mode = "bios";
        }
    }

    // The pump card only knows one fixed speed. A curve left from an old preset (35 % at idle → held at 50 %) while the card
    // shows the last point is exactly the "100 % on screen, 50 % for real" bug: such a curve becomes a fixed 100 %.
    internal static string PumpCurve(string curve)
    {
        try { return Curve.Parse(curve).Length > 1 ? "0:100" : curve; }
        catch (FormatException) { return curve; } // Tick reports it and leaves the pump to BIOS
    }

    FanRule[] CurrentRules() =>
        [.. fans.Where(f => f.Mode == "curve").Select(f => new FanRule(f.Control.Identifier.ToString(), f.Sensor, f.Curve))];

    void ApplyPreset(string id)
    {
        if (profiles.FirstOrDefault(p => p.Id == id) is { } mine) ApplyRules(mine.Fans, pump: false);
        else
        {
            var p = Presets.FirstOrDefault(p => p.Id == id);
            if (p.Id is null) throw new Exception("нет такого профиля");
            foreach (var f in fans.Where(f => !IsPump(f.Control)))
            {
                var curve = p.Curve(f.Control.Index);
                f.Mode = curve is null ? "bios" : "curve";
                if (curve is not null) f.Curve = curve;
                f.Error = null;
            }
        }
        preset = id;
        Save();
    }

    string PresetName(string? id) =>
        profiles.FirstOrDefault(p => p.Id == id)?.Name ?? Presets.FirstOrDefault(p => p.Id == id).Name ?? "свои настройки";

    // On NCT668x every write holds the shared ISA bus lock for 100 ms (the library sleeps inside it); the average moves
    // a little every tick, so three fans kept the lock a third of the time and HWiNFO complained. Under 2 % is inaudible.
    internal static bool DutyChanged(float sent, float duty) => Math.Abs(sent - duty) >= 2 || duty >= 100 && sent < 100;

    // When the board's NCT668x is in use by someone outside the shared ISA bus lock (BIOS, a tool that ignores the lock: its
    // page register is not 0xFF), the library waits up to 500 ms per byte with the lock held: 3 and 10.6 s in a row were
    // measured, and HWiNFO blames Pulse for it. So look first and leave the chip alone for that tick.
    // shortcut: reads LibreHardwareMonitorLib 0.9.6 private fields; without them it is null and nothing is skipped — recheck when the library is updated.
    Func<bool>? chipBusy;
    long busySince = -1;
    const int BusySkipMs = 10_000; // busy for longer is not a passing access: go through the library as before rather than leave the fans alone

    static Func<bool>? BusyProbe(IEnumerable<IHardware> hardware)
    {
        const BindingFlags Any = BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic;
        foreach (var h in hardware)
        {
            var chip = h.GetType().GetField("_superIO", Any)?.GetValue(h);
            if (chip?.GetType().GetProperty("Chip", Any)?.GetValue(chip)?.ToString()?.StartsWith("NCT668") != true) continue; // only these have the page register
            var lpc = chip.GetType().GetField("_lpcPort", Any)?.GetValue(chip);
            if (chip.GetType().GetField("_port", Any)?.GetValue(chip) is not ushort port
                || lpc?.GetType().GetMethod("ReadIoPort", Any) is not { } read) continue;
            return () => (byte)read.Invoke(lpc, [(ushort)(port + 4)])! != 0xFF;
        }
        return null;
    }

    internal static bool SkipBusy(bool busy, long now, ref long since)
    {
        if (!busy) { since = -1; return false; }
        if (since < 0) since = now;
        return now - since < BusySkipMs;
    }

    bool ChipBusy()
    {
        try { return SkipBusy(chipBusy?.Invoke() == true, Environment.TickCount64, ref busySince); }
        catch { chipBusy = null; return false; } // a courtesy to other tools, never a reason to stop the fans
    }

    // Who keeps the chip busy is not known yet: name the call that stalls (a normal read is ~10 ms, a write ~110 ms).
    // In the same moments the CPU's own read takes 0.5–1.6 s, about eight lines in ten minutes, hence the size limit.
    static readonly string SlowLog = Path.Combine(AppContext.BaseDirectory, "hardware-slow.log");
    static void Timed(string what, Action call)
    {
        long start = Environment.TickCount64;
        call();
        if (Environment.TickCount64 - start is >= 400 and var ms)
            try
            {
                if (!File.Exists(SlowLog) || new FileInfo(SlowLog).Length < 256_000)
                    File.AppendAllText(SlowLog, $"{DateTime.Now:yyyy-MM-dd HH:mm:ss} {what}: {ms} мс\n");
            }
            catch { /* a diagnostic only */ }
    }

    void Tick()
    {
        try
        {
            bool busy = ChipBusy();
            foreach (var h in AllHardware())
                if (!busy || h.HardwareType != HardwareType.SuperIO) Timed(h.Name + ": чтение", h.Update); // the CPU temperature does not come from that chip
            // All fan rules use the same CPU sensor. Keep one rolling average for it.
            float t = CpuTemp() ?? float.NaN;
            float avg = float.IsFinite(t) ? cpuAverage.Add(Environment.TickCount64, t) : float.NaN;
            foreach (var f in fans)
            {
                if (fatal is not null || checking) break; // stopped: only report, never drive the fans again; or the fan check has them
                // Asked again before every write: the stalls were measured inside a run of writes, after a clean read.
                // Speeds then wait for the next tick; a lost CPU sensor (100 % below) does not wait.
                if (float.IsFinite(t) && (busy || (busy = ChipBusy()))) break;
                if (f.Mode == "curve")
                {
                    try
                    {
                        var curve = f.Points();
                        // The curve follows the 10 s average and is the only rule: a jump to 100 % at 90 °C fought the user's
                        // own curve in every stress test (the CPU throttles itself at TjMax). Only a lost sensor forces 100 %.
                        var pct = float.IsFinite(t) ? Curve.Interp(curve, avg) : 100;
                        var control = f.Control.Control;
                        var duty = IsPump(f.Control) ? Math.Max(pct, PumpMin) : pct;
                        if (control.ControlMode != ControlMode.Software || DutyChanged(control.SoftwareValue, duty))
                            Timed($"{f.Control.Name}: {duty:0} %", () => control.SetSoftware(duty));
                        f.Error = null;
                        continue;
                    }
                    catch (FormatException e) { f.Error = e.Message + " — пока управляет BIOS"; }
                }
                if (f.Control.Control.ControlMode == ControlMode.Software) Timed(f.Control.Name + ": BIOS", f.Control.Control.SetDefault);
            }
        }
        catch (Exception e)
        {
            // Anything unexpected: hand all fans back to BIOS and stop, rather than leave them at a stale speed.
            timer.Stop();
            RestoreBios();
            fatal = "Ошибка, кулеры возвращены BIOS, управление остановлено: " + e.Message;
        }
        // Separate from the fan safety above: a lighting error must not stop fan control.
        try { LightingTick(); autoError = null; }
        catch (Exception e)
        {
            if (autoError != e.Message) Toast("Расписание / подсветка: " + e.Message, error: true);
            autoError = e.Message;
        }
        SendReadings();
    }

    void SendReadings()
    {
        if (web?.CoreWebView2 == null) return; // in the tray: no window, so nothing below runs, ReadMonitor included
        ReadMonitor();
        Send(new
        {
            type = "tick",
            gpu = gpuTemp,
            vram = vramTemp,
            ram = ramTemp,
            weatherIndex = WeatherScene ? PanelRenderer.WeatherIndex(lcd?.Data.Sky, DateTime.Now) : -1,
            fatal,
            temps = temps.Select(s => new { id = s.Identifier.ToString(), value = s.Value }),
            fans = fans.Select(f => new
            {
                id = f.Control.Identifier.ToString(),
                rpm = f.Rpm?.Value,
                duty = f.Control.Value,
                temp = CpuTemp(),
                error = f.Error,
            }),
        });
    }

    // Side-panel temperatures of the GPU, its memory and the DIMMs. Called only from SendReadings, i.e. only while the
    // window is open: in the tray nothing here runs, and before the first open the GPU and the SMBus are not even touched.
    // On a pool thread, one read at a time: the card takes ~70 ms and the SMBus may be held by another tool (HWiNFO);
    // neither may delay the fan loop. SendReadings shows the result on the next tick.
    void ReadMonitor()
    {
        if (Interlocked.Exchange(ref monitorBusy, 1) != 0) return;
        bool empty = gpuTemp is null && vramTemp is null && ramTemp is null;
        Task.Run(() =>
        {
            try
            {
                pc.IsGpuEnabled = pc.IsMemoryEnabled = true; // adds the hardware on the first call, does nothing after
                var list = pc.Hardware.Where(MonitorOnly).ToList();
                foreach (var h in list) h.Update();
                float? Hottest(Func<ISensor, bool> pick) => list.SelectMany(h => h.Sensors)
                    .Where(s => s.SensorType == SensorType.Temperature && s.Value is > 0 and < 150 && pick(s)).Max(s => s.Value);
                gpuTemp = Hottest(s => IsGpu(s.Hardware) && s.Name == "GPU Core");
                vramTemp = Hottest(s => IsGpu(s.Hardware) && s.Name.Contains("Memory")); // NVIDIA "GPU Memory Junction", AMD "GPU Memory"
                // Index 0 is the module's own SPD sensor; its other "temperatures" are the limits stored in the SPD.
                ramTemp = Hottest(s => s.Hardware.HardwareType == HardwareType.Memory && s.Index == 0);
                // Just opened: do not leave the rings empty until the next tick.
                if (empty && (gpuTemp ?? vramTemp ?? ramTemp) is not null && IsHandleCreated) BeginInvoke(SendReadings);
            }
            catch { /* a readout only: must never reach the handler that stops fan control */ }
            finally { monitorBusy = 0; }
        });
    }

    void SendInit() => Send(new
    {
        type = "init",
        admin,
        autostart,
        darkLock,
        tempRgb,
        weatherRgb,
        weatherSheet = new { x = PanelRenderer.WeatherX, y = PanelRenderer.WeatherY },
        weatherIndex = WeatherScene ? PanelRenderer.WeatherIndex(lcd?.Data.Sky, DateTime.Now) : -1,
        fanCheck,
        canSaveCheck = checkMin.Count > 0,
        checking,
        preset,
        rgb,
        board = pc.Hardware.FirstOrDefault(h => h.HardwareType == HardwareType.Motherboard)?.Name ?? "",
        rgbAvailable = rgbBoot != null,
        cpuAvailable = cpuSensor != null,
        effects = MysticLight.Effects.Select(e => new { name = e.Name, code = e.Code, hasColor = e.HasColor, hasRainbow = e.HasRainbow, hasSpeed = e.HasSpeed }),
        presets = Presets.Select(p => new { id = p.Id, name = p.Name, hint = p.Hint, user = false })
            .Concat(profiles.Select(p => new { id = p.Id, name = p.Name, hint = $"Свой · {p.Fans.Length} по кривой", user = true })),
        temps = temps.Select(s => new { id = s.Identifier.ToString(), name = s.Name, hw = s.Hardware.Name }),
        fans = fans.Select(f => new { id = f.Control.Identifier.ToString(), name = f.Control.Name, mode = f.Mode, sensor = f.Sensor, curve = f.Curve, pump = IsPump(f.Control) }),
        lcd = new
        {
            connected = lcd?.Size is not null,
            width = lcd?.Size?.W ?? 0,
            height = lcd?.Size?.H ?? 0,
            error = lcd?.Error,
            current = lcd?.Current,
            design, layouts,
            rotation = lcd?.Rotation ?? 0,
            items = lcdItems.Select(i => new { id = i.Id, name = i.Name, bounce = i.Bounce, speed = i.Speed, thumb = $"https://lcd.local/{i.Id}.png" }),
        },
    });

    /// <summary>Plays an item with its own bounce and speed (null or unknown id = the panel logo).</summary>
    void LcdShow(string? id) { var it = lcdItems.FirstOrDefault(i => i.Id == id); lcd?.Play(it?.Id, it?.Bounce ?? false, it?.Speed ?? 1); }

    LcdItem LcdFind(JsonElement m) => lcdItems.FirstOrDefault(i => i.Id == m.GetProperty("id").GetString()) ?? throw new Exception("нет такого файла");

    readonly ProgramProfiles programs = new();
    bool launching;
    ProgramCatalog.Entry[] catalog = [];
    bool discovering;
    readonly HashSet<string> requestedIcons = new(StringComparer.OrdinalIgnoreCase);

    async Task SendIcons(IEnumerable<string> paths)
    {
        var target = web;
        var pending = paths.Where(requestedIcons.Add).ToArray();
        foreach (var batch in pending.Chunk(12))
        {
            var icons = await Task.Run(() => batch.Select(path => new { path, src = ProgramCatalog.ReadIcon(path) }).ToArray());
            if (IsDisposed || target != web) return;
            Send(new { type = "programIcons", icons });
        }
    }

    async Task DiscoverPrograms()
    {
        if (discovering) return;
        var target = web;
        discovering = true;
        try
        {
            var found = await Task.Run(ProgramCatalog.Discover);
            if (!IsDisposed && target != null && target == web)
            {
                catalog = found;
                Send(new { type = "programCatalog", catalog });
                await SendIcons(catalog.Select(x => x.Path));
            }
        }
        catch (Exception e) { if (!IsDisposed) Toast("Список приложений. " + e.Message, true); }
        finally { discovering = false; }
    }

    void SendPrograms() => Send(new
    {
        type = "programInfo", hybrid = ProgramLauncher.HasHybridCores(programs.Cpus), cpus = programs.Cpus, paths = programs.Items.Select(p => p.Path),
        profile = programs.Selected, launching
    });

    async Task LaunchProgram()
    {
        if (launching) return;
        launching = true;
        try
        {
            var profile = programs.Selected ?? throw new InvalidOperationException("Выберите программу.");
            var path = profile.Path;
            var request = new ProgramLauncher.Request(path, profile.Priority, profile.Threads);
            await Task.Run(() => ProgramLauncher.Schedule(request));
            if (!IsDisposed) Toast(Path.GetFileName(path) + " запущен");
        }
        catch (Exception e) { if (!IsDisposed) Toast(e.Message, true); }
        finally
        {
            launching = false;
            if (!IsDisposed) Send(new { type = "launchDone" });
        }
    }

    void OnMessage(string json)
    {
        try
        {
            using var message = JsonDocument.Parse(json);
            var m = message.RootElement;
            switch (m.GetProperty("type").GetString())
            {
                case "systemInfo": case "health": case "startups":
                    _=ReadTools(m.GetProperty("type").GetString()!);
                    break;
                case "startupToggle":
                    try { StartupItems.Toggle(m.GetProperty("entry").Deserialize<StartupItems.Entry>(Json)!); }
                    finally { _=ReadTools("startups"); }
                    break;
                case "tweaks":
                case "changeTweak":
                    string? tweak = m.TryGetProperty("id",out var option) ? option.GetString() : null;
                    var revert = m.TryGetProperty("undo",out var reverse) && reverse.GetBoolean();
                    BeginInvoke(()=>ShowTweaks(tweak,revert));
                    break;
                case "windowsPage":
                    OpenWindowsPage(m.GetProperty("id").GetString());
                    break;
                case "appWindows": case "appProbe": case "appResume": case "appList": case "appUninstall": case "appInspect": case "appRemoveItem":
                    var operation = m.GetProperty("type").GetString()!;
                    int itemIndex = m.TryGetProperty("index",out var idx) ? idx.GetInt32() : -1;
                    BeginInvoke(()=>_=RemovalAction(operation,itemIndex));
                    break;
                case "cleanup":
                    _=AnalyzeCleanup(m.GetProperty("days").GetInt32(), m.GetProperty("oldCacheOnly").GetBoolean());
                    break;
                case "cleanStop":
                    cleaning?.Cancel();
                    break;
                case "cleanPage":
                    var category=m.GetProperty("category").GetString();
                    int offset=Math.Max(0,m.GetProperty("offset").GetInt32());
                    Send(new {type="cleanPage",category,offset,rows=candidates.Where(c=>c.Category==category).Skip(offset).Take(50)});
                    break;
                case "cleanRemove":
                    var categories=m.GetProperty("categories").Deserialize<string[]>(Json)!;
                    BeginInvoke(()=>_=CleanSelected(categories));
                    break;
                case "copySearch":
                    _ = SearchCopies(m.GetProperty("minimum").GetInt64());
                    break;
                case "copyPage":
                    if (copySearch == null && diskIndex != null) Send(new {type="copies", result=diskIndex.Copies(m.GetProperty("page").GetInt32())});
                    break;
                case "diskVolumes":
                    SendVolumes();
                    break;
                case "diskPick":
                    BeginInvoke(() => { try { PickDiskFolder(); } catch (Exception e) { Toast(e.Message, true); } });
                    break;
                case "diskClear":
                    ReleaseDiskIndex();
                    break;
                case "diskScan":
                    var drive = m.GetProperty("drive").GetString();
                    if (drive != null && (diskRoots.Contains(drive) || drive == pickedFolder))
                        _ = ScanDisk(drive);
                    else Send(new { type = "diskEnd", message = "Выберите диск или папку заново." });
                    break;
                case "diskEdit":
                    var edit = m.Clone();
                    BeginInvoke(() => _ = EditDiskItem(edit));
                    break;
                case "diskCopy":
                    if (diskIndex != null)
                    {
                        Clipboard.SetText(diskIndex.FullPath(m.GetProperty("id").GetInt32()));
                        Toast("Путь скопирован");
                    }
                    break;
                case "diskStop":
                    copySearch?.Cancel();
                    diskScan?.Cancel();
                    break;
                case "diskQuery":
                    _ = QueryDisk(m.Clone());
                    break;
                case "diskShow":
                    RevealDiskItem(m.GetProperty("id").GetInt32());
                    break;
                case "programInfo":
                    requestedIcons.Clear();
                    SendPrograms();
                    _ = SendIcons(programs.Items.Select(p => p.Path));
                    break;
                case "discoverPrograms":
                    _ = DiscoverPrograms();
                    break;
                case "addFromCatalog":
                    if (launching) break;
                    var entry = catalog.Single(x => x.Path == m.GetProperty("path").GetString());
                    programs.Add(entry.Path);
                    SendPrograms();
                    break;
                case "selectProgram":
                    if (launching) break;
                    programs.Select(m.GetProperty("index").GetInt32());
                    SendPrograms();
                    break;
                case "saveProgram":
                    try
                    {
                        programs.Change(m.GetProperty("priority").GetString()!,
                            m.GetProperty("threads").Deserialize<int[]>()!);
                    }
                    catch { SendPrograms(); throw; }
                    break;
                case "removeProgram":
                    if (launching) break;
                    programs.Remove();
                    SendPrograms();
                    break;
                case "pickProgram":
                    if (launching) break;
                    using (var dialog = new OpenFileDialog { Title = "Выберите программу", Filter = "Программы (*.exe)|*.exe", RestoreDirectory = true })
                    {
                        if (dialog.ShowDialog(this) != DialogResult.OK) break;
                        programs.Add(dialog.FileName);
                        SendPrograms();
                        _ = SendIcons([dialog.FileName]);
                    }
                    break;
                case "launchProgram":
                    _ = LaunchProgram();
                    break;
                case "ready":
                    gpuTemp = vramTemp = ramTemp = null; // what the window showed last time is stale by now
                    SendInit();
                    SendReadings();
                    if (notice is not null) Toast(notice, error: true);
                    notice = null;
                    break;

                case "rgb":
                    var fx = MysticLight.Effects.First(e => e.Code == m.GetProperty("effect").GetByte());
                    var color = ColorTranslator.FromHtml(m.GetProperty("color").GetString()!);
                    var state = new RgbState(fx.Code, m.GetProperty("speed").GetInt32(), m.GetProperty("brightness").GetInt32(),
                                             $"#{color.R:X2}{color.G:X2}{color.B:X2}", m.GetProperty("rainbow").GetBoolean());
                    if (appliedAccent != 0 && !rgbDark) RestoreBaseLighting();
                    MysticLight.Apply(fx, state.Speed, state.Brightness, (color.R, color.G, color.B), state.Rainbow);
                    (rgbPrev, rgb) = (rgb, state);
                    var wasAutomatic = tempRgb.Enabled || weatherRgb;
                    SetWeatherRgb(false);
                    tempRgb = tempRgb with { Enabled = false }; // a chosen effect wins over the temperature color
                    Save();
                    if (wasAutomatic) SendInit();
                    Toast($"Подсветка: {fx.Name}");
                    break;

                case "weatherRgb":
                    bool match = m.GetProperty("enabled").GetBoolean();
                    if (match && !WeatherScene) throw new InvalidOperationException("Сначала примените фон по погоде.");
                    SetWeatherRgb(match);
                    Save(); SendInit();
                    LightingTick();
                    break;

                case "tempRgb":
                    int lo = m.GetProperty("min").GetInt32(), hi = m.GetProperty("max").GetInt32();
                    if (lo < 0 || hi > 110 || hi - lo < 5) throw new FormatException("температуры: от 0 до 110 °C, разница не меньше 5");
                    tempRgb = new TempRgb(m.GetProperty("enabled").GetBoolean(), lo, hi);
                    SetWeatherRgb(false);
                    if (!rgbDark) RestoreRgbLook();
                    Save(); SendInit();
                    Toast(tempRgb.Enabled ? $"Цвет от температуры: синий {lo} °C → красный {hi} °C" : "Цвет от температуры выключен");
                    break;

                case "fanCheck":
                    FanCheck();
                    break;

                case "rgbUndo":
                    if (appliedAccent != 0 && !rgbDark) RestoreBaseLighting();
                    MysticLight.Undo();
                    SetWeatherRgb(false);
                    tempRgb = tempRgb with { Enabled = false };
                    (rgb, rgbPrev) = (rgbPrev, rgb); // pressing it again goes forward again
                    Save();
                    SendInit();
                    Toast("Вернул предыдущую подсветку");
                    break;

                case "preset":
                    ApplyPreset(m.GetProperty("id").GetString()!);
                    SendInit();
                    Tick();
                    Toast("Профиль: " + PresetName(preset));
                    break;

                case "saveProfile":
                    SaveProfile(m.GetProperty("name").GetString() ?? "", CurrentRules());
                    break;

                // Quiet curve, but each fan never below the lowest % it turned at in the check (+5 % to start reliably).
                // Empty headers stay on BIOS; the pump keeps its own setting.
                case "saveCheckProfile":
                    if (checkMin.Count == 0) throw new Exception("сначала проведи проверку кулеров до конца");
                    const string quiet = "40:25 60:35 75:60 85:100";
                    FanRule[] rules = [.. fans.SelectMany(f =>
                    {
                        var fid = f.Control.Identifier.ToString();
                        if (IsPump(f.Control)) return f.Mode == "curve" ? [new FanRule(fid, f.Sensor, f.Curve)] : Array.Empty<FanRule>();
                        return checkMin.GetValueOrDefault(fid) is int min ? [new FanRule(fid, f.Sensor, Curve.Floor(quiet, min + 5))] : [];
                    })];
                    SaveProfile("Тихий по проверке", rules);
                    break;

                case "deleteProfile":
                    var id = m.GetProperty("id").GetString();
                    var gone = profiles.FirstOrDefault(p => p.Id == id) ?? throw new Exception("нет такого профиля");
                    profiles.Remove(gone);
                    if (preset == id) preset = null; // the fans keep running as they are
                    Save();
                    SendInit();
                    Toast("Удалён профиль: " + gone.Name);
                    break;

                case "fan":
                    var fan = fans.First(f => f.Control.Identifier.ToString() == m.GetProperty("id").GetString());
                    var mode = m.GetProperty("mode").GetString() == "curve" ? "curve" : "bios";
                    var curve = Curve.Format(Curve.Parse(m.GetProperty("curve").GetString() ?? "")); // throws on bad input
                    (fan.Mode, fan.Curve, preset) = (mode, curve, null);
                    Save();
                    Tick();
                    break;

                case "layoutStore":
                    StoreLayout(m);
                    break;
                case "currentFrame":
                    if (design?.Enabled == true && lcd?.DesignFrame is { } frame)
                        Send(new { type = "currentFrame", image = Convert.ToBase64String(frame.Jpeg), frame.UpsideDown, weather = lcd.Data.Weather });
                    break;
                case "layoutPreview":
                    PreviewLayout(m);
                    break;
                case "layoutApply":
                    ApplyDesign(m);
                    break;
                case "lcdPlay":
                    var item = LcdFind(m);
                    ChooseMedia(item.Id);
                    Save(); SendInit();
                    Toast("На экране: " + item.Name);
                    break;

                case "lcdBounce":
                    var bi = LcdFind(m);
                    var nb = bi with { Bounce = m.GetProperty("on").GetBoolean() };
                    lcdItems[lcdItems.IndexOf(bi)] = nb;
                    if (lcd!.Current == nb.Id) LcdShow(nb.Id);
                    Save(); SendInit();
                    Toast(nb.Bounce ? "Туда-обратно: 0 → 100 → 0" : "По кругу: 0 → 100, 0 → 100");
                    break;

                case "lcdSpeed":
                    var si = LcdFind(m);
                    var sp = m.GetProperty("speed").GetDouble();
                    if (sp is < 0.25 or > 4) throw new FormatException("скорость: от 0.25× до 4×");
                    lcdItems[lcdItems.IndexOf(si)] = si with { Speed = sp };
                    if (lcd!.Current == si.Id) LcdShow(si.Id);
                    Save(); SendInit();
                    break;

                case "lcdOff":
                    ChooseMedia(null);
                    Save(); SendInit();
                    Toast("Экран: логотип водянки");
                    break;

                case "lcdDelete":
                    var del = LcdFind(m);
                    if (layouts.Values.Any(x => x.Home.Background == del.Id)) throw new InvalidOperationException("Фон используется в сохранённом оформлении.");
                    if (design?.Home.Background == del.Id)
                    {
                        if (design.Enabled) throw new InvalidOperationException("Сначала смените фон в конструкторе.");
                        design = design with { Home = design.Home with { Background = "0" } };
                    }
                    if (lcd!.Current == del.Id) lcd.Play(null);
                    lcdItems.Remove(del);
                    foreach (var ext in new[] { ".zt", ".png" }) File.Delete(Path.Combine(LcdPlayer.Dir, del.Id + ext));
                    Save(); SendInit();
                    Toast("Удалено: " + del.Name);
                    break;

                // Dialogs open after this handler returns: a modal loop inside a WebView2 event is not allowed.
                case "backup":
                case "restore":
                    var restore = m.GetProperty("type").GetString() == "restore";
                    BeginInvoke(() =>
                    {
                        try { if (restore) Restore(); else Backup(); }
                        catch (Exception e) { Toast((restore ? "Не удалось восстановить: " : "Не удалось сохранить копию: ") + e.Message, error: true); }
                    });
                    break;

                case "darkLock":
                    darkLock = m.GetProperty("on").GetBoolean();
                    Darkness();
                    Save(); SendInit();
                    Toast(darkLock ? "Подсветка и экран будут гаснуть при блокировке и сне" : "При блокировке подсветка больше не гаснет");
                    break;

                case "autostart":
                    var on = m.GetProperty("on").GetBoolean();
                    SetAutostart(on);
                    autostart = on;
                    Save(); SendInit();
                    Toast(on ? "Запуск вместе с Windows включён" : "Автозапуск выключен");
                    break;

                case "lcdRotate":
                    var deg = m.GetProperty("deg").GetInt32();
                    if (deg is not (0 or 90 or 180 or 270)) throw new FormatException("поворот: 0, 90, 180 или 270");
                    lcd!.Rotation = deg;
                    Save(); SendInit();
                    Toast($"Поворот экрана: {deg}°");
                    break;

                // A new photo / GIF / video: the UI decodes it to JPEG frames at the screen size and sends them here one by one.
                case "lcdBegin":
                    lcdUpload.Clear();
                    break;

                case "lcdFrame":
                    var jpeg = m.GetProperty("jpeg").GetBytesFromBase64();
                    if (jpeg.Length is < 4 or > 450_000 || jpeg[0] != 0xFF || jpeg[1] != 0xD8) throw new FormatException("кадр не JPEG или больше 450 КБ");
                    if (lcdUpload.Count >= 3000) throw new FormatException("больше 3000 кадров — возьми ролик покороче");
                    lcdUpload.Add((jpeg, Math.Clamp(m.GetProperty("delay").GetInt32(), 10, 10_000)));
                    break;

                case "lcdEnd":
                    if (lcdUpload.Count == 0) throw new Exception("нет кадров");
                    var title = (m.GetProperty("name").GetString() ?? "").Trim();
                    var newId = "m" + DateTime.Now.Ticks;
                    Zt.Write(Path.Combine(LcdPlayer.Dir, newId + ".zt"), lcdUpload);
                    File.WriteAllBytes(Path.Combine(LcdPlayer.Dir, newId + ".png"), m.GetProperty("thumb").GetBytesFromBase64());
                    lcdUpload.Clear();
                    lcdItems.Add(new LcdItem(newId, title.Length is > 0 and <= 60 ? title : "Без названия"));
                    ChooseMedia(newId);
                    Save(); SendInit();
                    Toast("Добавлено и включено на экране");
                    break;
            }
        }
        catch (Exception e)
        {
            Toast(e.Message, error: true);
        }
    }

    void Save()
    {
        var screen = lcdDark ? lcdBeforeDark : lcd?.Current;
        File.WriteAllText(ConfigPath, JsonSerializer.Serialize(new Config(timer.Interval, CurrentRules(), preset, rgb, [.. profiles], rgbPrev,
            [.. lcdItems], screen, lcd?.Rotation ?? 0, autostart, night, tempRgb, darkLock, design, layouts, weatherRgb), Json));
    }

    /// <summary>Same name = overwrite, so a profile can be updated after tweaking curves. Applies it right away.</summary>
    void SaveProfile(string name, FanRule[] rules)
    {
        name = name.Trim();
        if (name.Length is 0 or > 40) throw new FormatException("имя профиля: от 1 до 40 символов");
        var existing = profiles.FirstOrDefault(p => p.Name.Equals(name, StringComparison.CurrentCultureIgnoreCase));
        var saved = new FanProfile(existing?.Id ?? "u" + DateTime.Now.Ticks, name, rules);
        if (existing is null) profiles.Add(saved);
        else profiles[profiles.IndexOf(existing)] = saved;
        ApplyPreset(saved.Id); // saves the config too
        SendInit();
        Tick();
        Toast((existing is null ? "Сохранён профиль: " : "Обновлён профиль: ") + name);
    }

    float? CpuTemp() => cpuSensor?.Value;

    static (byte, byte, byte) Hex(string c) { var x = ColorTranslator.FromHtml(c); return (x.R, x.G, x.B); }

    void Darkness()
    {
        bool off = darkLock && (locked || asleep);
        bool lcdWant = off, rgbWant = rgbBoot != null && off;
        if (lcdWant != lcdDark)
        {
            if (lcdWant) { lcdBeforeDark = lcd?.Current; lcd?.Play(null); }
            else if (lcdBeforeDark is not null) LcdShow(lcdBeforeDark);
            lcdDark = lcdWant;
        }
        SyncDesign();
        if (rgbWant != rgbDark)
        {
            rgbDark = rgbWant;
            if (rgbWant) MysticLight.ApplyLive(MysticLight.Fx(0), 1, 0, (0, 0, 0), false);
            else RestoreRgbLook();
        }
    }

    void OnSession(object? _, SessionSwitchEventArgs e)
    {
        if (e.Reason is not (SessionSwitchReason.SessionLock or SessionSwitchReason.SessionUnlock)) return;
        OnUi(() => { locked = e.Reason == SessionSwitchReason.SessionLock; DarkSafe(); });
    }

    void OnPower(object? _, PowerModeChangedEventArgs e)
    {
        if (e.Mode is not (PowerModes.Suspend or PowerModes.Resume)) return;
        OnUi(() => { asleep = e.Mode == PowerModes.Suspend; DarkSafe(); });
    }

    // Synchronous: on Suspend the PC is about to sleep, a queued call could run only after waking.
    void OnUi(Action a) { if (IsDisposed || !IsHandleCreated) return; if (InvokeRequired) Invoke(a); else a(); }

    void DarkSafe()
    {
        try { Darkness(); }
        catch (Exception e) { Toast("Подсветка при блокировке: " + e.Message, error: true); }
    }

    void LightingTick()
    {
        if (rgbBoot == null || rgbDark) return;
        if (weatherRgb && WeatherScene && widgetFeed != null && lcd is { Error: null } player)
        {
            int accent = player.WeatherColor;
            if (accent == 0 || accent == appliedAccent) return;
            var color = Color.FromArgb(accent);
            // LEDs are linear, the screen is not: sent as is, the picture's colour comes out pale on the fans.
            static byte Led(byte v) => (byte)Math.Round(255 * Math.Pow(v / 255.0, 2.2));
            MysticLight.ApplyLive(MysticLight.Fx(1), 1, rgb?.Brightness ?? 10, (Led(color.R), Led(color.G), Led(color.B)), false);
            appliedAccent = accent;
            return;
        }
        if (appliedAccent != 0) RestoreRgbLook();
        else TempColorTick();
    }

    void RestoreRgbLook()
    {
        liveColor = null;
        if (tempRgb.Enabled && !rgbDark)
        {
            TempColorTick();
            if (liveColor != null) { appliedAccent = 0; return; }
        }
        RestoreBaseLighting();
    }

    void RestoreBaseLighting()
    {
        if (rgbBoot == null) return;
        if (rgb is { } s) MysticLight.ApplyLive(MysticLight.Fx(s.Effect), s.Speed, s.Brightness, Hex(s.Color), s.Rainbow);
        else if (rgbBoot is not null) MysticLight.WriteLive(rgbBoot);
        appliedAccent = 0;
    }

    void TempColorTick()
    {
        if (!tempRgb.Enabled || rgbDark || CpuTemp() is not float t || float.IsNaN(t)) return;
        var c = Auto.TempColor(t, tempRgb.Min, tempRgb.Max);
        if (c == liveColor) return;
        MysticLight.ApplyLive(MysticLight.Fx(1), 1, 10, c, false);
        liveColor = c;
    }

    /// <summary>
    /// Every fan except the pump goes 100 → 0 % in steps; at each step its RPM is read after it settles.
    /// Shows which headers are empty, the lowest % a fan still turns at, and whether it stops at 0 %.
    /// </summary>
    async void FanCheck()
    {
        if (checking || fatal is not null) return;
        checking = true;
        int[] steps = [100, 70, 50, 35, 25, 15, 10, 5, 0];
        var targets = fans.Where(f => !IsPump(f.Control)).ToList();
        var seen = targets.ToDictionary(f => f, _ => new List<(int Duty, float Rpm)>());
        string? abort = null;
        try
        {
            for (int i = 0; i < steps.Length && abort is null; i++)
            {
                foreach (var f in targets) f.Control.Control.SetSoftware(steps[i]);
                Send(new { type = "fanCheck", step = i + 1, of = steps.Length, duty = steps[i] });
                await Task.Delay(i == 0 ? 8000 : 6000); // let the fans spin up / down
                foreach (var h in AllHardware()) h.Update();
                if (CpuTemp() >= 80) abort = "процессор нагрелся до 80 °C — проверку прервал";
                foreach (var f in targets) seen[f].Add((steps[i], f.Rpm?.Value ?? 0));
            }
        }
        catch (Exception e) { abort = e.Message; }
        finally { checking = false; Tick(); } // curves / BIOS take over again right away

        const float Spinning = 150; // RPM below this = standing (sensors read a little noise)
        checkMin = abort is not null ? [] : targets.ToDictionary(f => f.Control.Identifier.ToString(), f =>
        {
            var r = seen[f];
            var spinning = r.TakeWhile(x => x.Rpm >= Spinning).ToList();
            return r.FirstOrDefault().Rpm < Spinning ? null : (int?)(spinning.Count > 0 ? spinning[^1].Duty : 100);
        });
        fanCheck = new
        {
            abort,
            at = DateTime.Now.ToString("HH:mm"),
            fans = targets.Select(f =>
            {
                var r = seen[f];
                var max = r.FirstOrDefault().Rpm;
                var spinning = r.TakeWhile(x => x.Rpm >= Spinning).ToList(); // from 100 % down until it first stops
                return new
                {
                    id = f.Control.Identifier.ToString(),
                    name = f.Control.Name,
                    connected = max >= Spinning,
                    maxRpm = Math.Round(max),
                    minDuty = spinning.Count > 0 ? spinning[^1].Duty : (int?)null,
                    stops = r.Count == steps.Length && r[^1].Rpm < Spinning,
                };
            }),
        };
        SendInit();
        Toast(abort is null ? "Проверка кулеров готова" : "Проверка прервана: " + abort, error: abort is not null);
    }

    void Toast(string text, bool error = false) => Send(new { type = "toast", text, error });

    void Send(object msg)
    {
        web?.CoreWebView2?.PostWebMessageAsJson(JsonSerializer.Serialize(msg, Json));
    }

    void RestoreBios()
    {
        foreach (var f in fans)
            try { f.Control.Control.SetDefault(); } catch { /* keep restoring the rest */ }
    }

    public void ShowFromTray()
    {
        LoadWeb();
        Show();
        WindowState = FormWindowState.Normal;
        Activate();
    }

    protected override void OnFormClosing(FormClosingEventArgs e)
    {
        // The X button hides to tray so the curves keep running; shutdown, logoff and "Выход" really exit.
        if (e.CloseReason == CloseReason.UserClosing && !exiting)
        {
            e.Cancel = true;
            Hide();
            return;
        }
        base.OnFormClosing(e);
    }

    protected override void OnFormClosed(FormClosedEventArgs e)
    {
        cleaning?.Cancel();
        ReleaseDiskIndex();
        SystemEvents.SessionSwitch -= OnSession; // static events: would keep calling a closed form
        StopDesign();
        SystemEvents.PowerModeChanged -= OnPower;
        timer.Stop();
        if (appliedAccent != 0 && !rgbDark)
            try { RestoreBaseLighting(); } catch { /* controller disconnected */ }
        RestoreBios();
        lcd?.Dispose(); // the screen goes back to its own logo
        SpinWait.SpinUntil(() => monitorBusy == 0, 1000); // do not close the hardware under a read in flight
        pc.Close();
        tray.Visible = false;
        base.OnFormClosed(e);
    }

    static bool IsGpu(IHardware h) => h.HardwareType is HardwareType.GpuNvidia or HardwareType.GpuAmd or HardwareType.GpuIntel;
    static bool MonitorOnly(IHardware h) => IsGpu(h) || h.HardwareType == HardwareType.Memory;
    // Without what ReadMonitor adds: GPU fan controls must not become Pulse fans, and those reads stay out of the fan loop.
    IEnumerable<IHardware> AllHardware() => pc.Hardware.Where(h => !MonitorOnly(h)).SelectMany(h => h.SubHardware.Prepend(h));
}
