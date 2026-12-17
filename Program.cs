using System.Globalization;
using System.Diagnostics;
using System.Security.Principal;

static class Program
{
    [STAThread]
    static int Main(string[] args)
    {
        if (args is ["--selftest"]) return SelfTest();
        if (args is ["--check-system"])
        {
            Console.WriteLine(System.Text.Json.JsonSerializer.Serialize(PcInfo.SystemCards(), System.Text.Json.JsonSerializerOptions.Web));
            return 0;
        }
        if (args is ["--check-tools"])
        {
            var cards = PcInfo.SystemCards();
            var drives = PcInfo.Drives();
            Console.WriteLine($"System cards: {cards.Count}, drives: {drives.Count}");
            foreach (var drive in drives) Console.WriteLine(drive.Title + " · " + string.Join(" · ", drive.Fields.Values));
            foreach (var group in Cleanup.Find(default).GroupBy(c => c.Category))
                Console.WriteLine($"{group.Key}: {group.Count()} ({group.Sum(c=>c.Bytes)/1048576d:N1} MB)");
            return cards.Count > 0 && drives.Count > 0 ? 0 : 1;
        }
        if (args is ["--user-uninstall", var appId]) return AppRemoval.RunWorker(appId);
        if (args is ["--user-launch", var userPayload]) return ProgramLauncher.RunWorker(userPayload);
        using var identity = WindowsIdentity.GetCurrent();
        if (!new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator))
        {
            var elevated = new ProcessStartInfo(Application.ExecutablePath) { UseShellExecute = true, Verb = "runas" };
            foreach (var arg in args) elevated.ArgumentList.Add(arg);
            try { Process.Start(elevated)?.Dispose(); return 0; }
            catch (System.ComponentModel.Win32Exception e) when (e.NativeErrorCode == 1223) { return 1; }
        }
        if (args is ["--lcdprobe", var zt]) return LcdProbe(zt);
        if (args is ["--after-exit", var parent, ..] && int.TryParse(parent, out int pid))
        {
            try
            {
                using var previous = Process.GetProcessById(pid);
                if (!previous.WaitForExit(30000)) return 1;
            }
            catch (ArgumentException) { /* already closed */ }
        }

        // Two copies would fight over the same fans.
        using var single = new Mutex(true, "Pulse.SingleInstance", out var first);
        var tray = args.Contains("--tray"); // started by Windows at logon: stay in the tray
        if (!first)
        {
            if (args.Contains("--restart"))
            {
                if (!EventWaitHandle.TryOpenExisting(RestartEvent, out var signal)) return 2;
                using (signal) signal.Set();
                return 0;
            }
            if (tray) return 1;
            // Opened again by hand: bring up the running copy's window instead.
            try { AllowSetForegroundWindow(-1); EventWaitHandle.OpenExisting(ShowEvent).Set(); }
            catch { MessageBox.Show("Программа уже запущена — она в трее.", "Pulse"); }
            return 1;
        }

        using var show = new EventWaitHandle(false, EventResetMode.AutoReset, ShowEvent);
        using var restart = new EventWaitHandle(false, EventResetMode.AutoReset, RestartEvent);
        ApplicationConfiguration.Initialize();
        var form = new MainForm(startHidden: tray);
        ThreadPool.RegisterWaitForSingleObject(restart, (_, _) => {
            if (form.IsHandleCreated) form.BeginInvoke(form.RestartPulse);
        }, null, -1, false);
        ThreadPool.RegisterWaitForSingleObject(show, (_, _) => { if (form.IsHandleCreated) form.BeginInvoke(form.ShowFromTray); }, null, -1, false);
        Application.Run(form);
        return 0;
    }

    const string ShowEvent = "Pulse.Show";
    const string RestartEvent = "Pulse.Restart";

    // The new copy got focus from the user's click; this lets the running copy take it, or its window opens behind others.
    [System.Runtime.InteropServices.DllImport("user32.dll")] static extern bool AllowSetForegroundWindow(int processId);

    /// <summary>Handshake with the AIO screen and play a .zt for 6 s: dev check on real hardware.</summary>
    static int LcdProbe(string zt)
    {
        using var lcd = ThermalrightLcd.Open();
        if (lcd is null) { Console.WriteLine("экран не найден"); return 1; }
        Console.WriteLine($"PM={lcd.Pm} SUB={lcd.Sub} {lcd.Width}x{lcd.Height} jpeg={lcd.Jpeg}");
        var frames = Zt.Read(zt);
        var sw = System.Diagnostics.Stopwatch.StartNew();
        for (int i = 0; sw.ElapsedMilliseconds < 6000; i = (i + 1) % frames.Length)
        {
            lcd.Write(lcd.Frame(frames[i].Jpeg));
            Thread.Sleep(frames[i].DelayMs);
        }
        Console.WriteLine($"ok, {frames.Length} кадров");
        return 0;
    }

    static int SelfTest()
    {
        void Check(bool ok, string what) { if (!ok) throw new Exception("selftest: " + what); }
        static bool Throws(Action a) { try { a(); return false; } catch { return true; } }

        Check(AppRemoval.Segment("Example App") && new[] { "Temp", "Microsoft", "Packages", "Pulse", "..", @"..\Other", "C:dir", "Apps.", "APP~1", "a/b" }
            .All(s => !AppRemoval.Segment(s)), "ограничения путей очистки программ");
        var uninstall = new AppRemoval.App("Example","Example Vendor","1",true,Microsoft.Win32.RegistryView.Registry64,
            "Example",false,"","\"C:\\Program Files\\Example\\unins000.exe\" /remove");
        Check(AppRemoval.Resolve(uninstall) is { File: @"C:\Program Files\Example\unins000.exe", Arguments: "/remove" },
            "путь к мастеру с пробелами");
        Check(AppRemoval.Resolve(uninstall with { Command=@"C:\My App\uninstall.exe" })?.Arguments=="","локальный мастер");
        Check(new[] { "cmd.exe /c setup.exe", @"\\server\share\setup.exe", @"C:\Windows\System32\rundll32.exe x",
            @"C:\bad\setup.exe.bat", @"C:\test\..\setup.exe", "uninstall.exe" }
            .All(c=>!AppRemoval.SupportsDirect(uninstall with {Command=c})), "неподдерживаемые команды остаются в Windows");
        ProgramLauncher.Cpu[] cpus = [new(0, 0, 1), new(1, 0, 1), new(2, 2, 0)];
        Check(ProgramLauncher.Mask(cpus, [0, 1, 2]) == 0, "все потоки без ограничения");
        Check(ProgramLauncher.Mask(cpus, [0, 2]) == 5, "выбор отдельных потоков");
        Check(Throws(() => ProgramLauncher.Mask(cpus, [])), "пустой набор потоков");
        Check(Throws(() => ProgramLauncher.Mask(cpus, [0, 0])), "повтор потока");
        Check(Throws(() => ProgramLauncher.Mask(cpus, [4])), "несуществующий поток");

        var curve = Curve.Parse("30:25 50:35 70:60 85:100");
        Check(Curve.Interp(curve, 10) == 25, "ниже кривой");
        Check(Curve.Interp(curve, 40) == 30, "между точками");
        Check(Curve.Interp(curve, 70) == 60, "ровно в точке");
        Check(Curve.Interp(curve, 99) == 100, "выше кривой");
        Check(Curve.Format(curve) == "30:25 50:35 70:60 85:100", "формат");
        Check(Curve.Interp(Curve.Parse("0:50"), 70) == 50, "одна точка = фикс. скорость");
        Check(Throws(() => Curve.Parse("50:30 40:60")), "убывающая кривая");
        Check(Throws(() => Curve.Parse("50:130")), "процент > 100");
        Check(Throws(() => Curve.Parse("")), "пустая");
        Check(Throws(() => Curve.Parse("50-30")), "мусор");
        Effect Fx(string name) => MysticLight.Effects.Single(e => e.Name == name);
        var p = new byte[MysticLight.ReportLen];
        p[0] = MysticLight.ReportId;
        p[74 + 4] = 0x28; p[74 + 8] = 0x81; // as the board had it
        MysticLight.SetEffect(p, Fx("Статичный"), 2, 10, (255, 16, 0), rainbow: true);
        Check(p[0] == 0x52, "report id не трогаем");
        Check(p[1] == 1 && p[2] == 255 && p[3] == 16 && p[4] == 0 && p[5] == 0x29 && p[9] == 0x80, "статичный = то, что пишет MSI");
        Check(p[53] == 1 && p[54] == 255 && p[62] == 0, "JRAINBOW3");
        Check(p.AsSpan(74, 8).SequenceEqual(p.AsSpan(31, 8)) && p[82] == 0x81, "статичный цвет и яркость синхронизированы");
        var testStatic = (byte[])p.Clone();
        testStatic[82] = 0x3F;
        MysticLight.SetEffect(testStatic, Fx("Статичный"), 1, 4, (255, 0, 0), false);
        Check(Convert.ToHexString(testStatic, 74, 9) == "01FF000011FF00008F", "статичный красный 40% на MEG Z790 ACE");

        MysticLight.SetEffect(p, Fx("Радужная волна"), 0, 5, (1, 2, 3), rainbow: false);
        Check(p[1] == 26 && p[5] == (5 << 2) && (p[9] & 0x80) == 0, "радужная волна: код, скорость, яркость, без своего цвета");
        // JRAINBOW1-3 follow the onboard block on this board: it needs the whole look, not only the effect code.
        Check(p[74] == 26 && p[78] == (5 << 2 | 0x80) && p[82] == 0x31, "радужная волна: мастер получает скорость, яркость и радугу");

        MysticLight.SetEffect(p, Fx("Дыхание"), 2, 10, (0, 0, 255), rainbow: true);
        Check(p[1] == 2 && p[4] == 255 && p[5] == 0x2A && (p[9] & 0x80) != 0, "дыхание: радуги нет, свой цвет");
        Check(p.AsSpan(74, 8).SequenceEqual(p.AsSpan(31, 8)) && p[77] == 255 && p[82] == 0x81, "дыхание: мастер получает цвет и скорость, синхронизация снята");

        MysticLight.SetEffect(p, Fx("Выключено"), 1, 10, (9, 9, 9), rainbow: false);
        Check(Enumerable.Range(0, 6).All(i => p[new[] { 1, 11, 21, 31, 42, 53 }[i]] == 0), "выключено");

        Check(!MainForm.DutyChanged(35f, 36.5f) && MainForm.DutyChanged(35f, 37f) && MainForm.DutyChanged(60f, 57.9f), "кулеры: мелкий сдвиг оборотов не пишется в чип");
        Check(MainForm.DutyChanged(99f, 100f) && !MainForm.DutyChanged(100f, 100f), "кулеры: 100 % при перегреве пишется всегда");
        long busySince = -1;
        Check(MainForm.SkipBusy(true, 1000, ref busySince) && MainForm.SkipBusy(true, 10_999, ref busySince) && !MainForm.SkipBusy(true, 11_000, ref busySince),
            "кулеры: занятый чип пропускаем не дольше 10 с");
        Check(!MainForm.SkipBusy(false, 12_000, ref busySince) && MainForm.SkipBusy(true, 13_000, ref busySince), "кулеры: чип освободился — отсчёт заново");
        // MainForm.BusyProbe reaches into the sensor library; a library update that renames these must not pass silently.
        const System.Reflection.BindingFlags any = System.Reflection.BindingFlags.Instance | System.Reflection.BindingFlags.Public | System.Reflection.BindingFlags.NonPublic;
        var lhm = typeof(LibreHardwareMonitor.Hardware.Computer).Assembly;
        var nct = lhm.GetType("LibreHardwareMonitor.Hardware.Motherboard.Lpc.Nct677X");
        Check(lhm.GetType("LibreHardwareMonitor.Hardware.Motherboard.SuperIOHardware")?.GetField("_superIO", any) != null
              && nct?.GetProperty("Chip", any) != null && nct.GetField("_port", any)?.FieldType == typeof(ushort)
              && nct.GetField("_lpcPort", any)?.FieldType.GetMethod("ReadIoPort", any) != null, "кулеры: проверка занятости чипа видит поля библиотеки");
        var tweakIds = WindowsTweaks.Ids.ToArray();
        Check(tweakIds.Distinct().Count() == tweakIds.Length, "твики: id не повторяются");
        foreach (var id in tweakIds) Check(MainForm.WindowsPage(id).File.Length > 0, "твик открывается в Windows: " + id);

        // .zt: what we write must read back the same (TRCC stores end times, we store delays)
        var tmp = Path.GetTempFileName();
        Zt.Write(tmp, [([0xFF, 0xD8, 1], 40), ([0xFF, 0xD8, 2, 3], 1000)]);
        var zt = Zt.Read(tmp);
        var prepared = Zt.Read(tmp, bytes => [42, .. bytes]);
        File.Delete(tmp);
        Check(prepared.Length == zt.Length && prepared.Select((f, i) => f.DelayMs == zt[i].DelayMs &&
            f.Jpeg[0] == 42 && f.Jpeg.AsSpan(1).SequenceEqual(zt[i].Jpeg)).All(ok => ok), "подготовка кадров без изменения таймингов");
        Check(zt.Length == 2 && zt[0].DelayMs == 40 && zt[1].DelayMs == 1000 && zt[1].Jpeg.SequenceEqual(new byte[] { 0xFF, 0xD8, 2, 3 }), ".zt туда-обратно");
        Check(Throws(() => { File.WriteAllBytes(tmp, [0xDC, 5, 0, 0, 0]); try { Zt.Read(tmp); } finally { File.Delete(tmp); } }), ".zt битый");
        using (var bmp = new Bitmap(320, 240))
        {
            using (var g = Graphics.FromImage(bmp)) { g.Clear(Color.Blue); g.FillRectangle(Brushes.Red, 0, 0, 160, 240); }
            var ms = new MemoryStream(); bmp.Save(ms, System.Drawing.Imaging.ImageFormat.Jpeg);
            using var r = new Bitmap(new MemoryStream(LcdPlayer.Rotate(ms.ToArray(), 180, 320, 240)));
            Check(r.Width == 320 && r.GetPixel(300, 120).R > 200 && r.GetPixel(20, 120).B > 200, "поворот 180°");
        }
        var task = System.Xml.Linq.XDocument.Parse(Autostart.TaskXml(@"D:\R&D <x>\a.exe", @"PC\user"));
        Check(task.Descendants().First(x => x.Name.LocalName == "Command").Value == @"D:\R&D <x>\a.exe"
              && task.Descendants().First(x => x.Name.LocalName == "ExecutionTimeLimit").Value == "PT0S", "XML задания автозапуска");
        Check(MainForm.PumpCurve("35:35 55:50 70:75 80:100") == "0:100" && MainForm.PumpCurve("0:75") == "0:75", "помпа: кривая пресета → 100 %");
        var sm = new Smoother(10_000);
        Check(sm.Add(0, 40) == 40 && sm.Add(2000, 40) == 40 && sm.Add(4000, 40) == 40 && sm.Add(6000, 40) == 40 && sm.Add(8000, 80) == 48
              && sm.Add(30_000, 80) == 80, "сглаживание температуры");
        Check(Curve.Floor("40:25 60:35 75:60 85:100", 40) == "40:40 60:40 75:60 85:100", "кривая с минимумом");
        Check(Auto.TempColor(30, 40, 85) is (_, _, 255) and var cold && cold.R < 100 && Auto.TempColor(95, 40, 85) == (255, 0, 0), "цвет от температуры");
        Check(LcdPlayer.PingPong(new[] { 1, 2, 3, 4 }).SequenceEqual(new[] { 1, 2, 3, 4, 3, 2 }) && LcdPlayer.PingPong(new[] { 1, 2 }).Length == 2, "туда-обратно");
        Check(ThermalrightLcd.Resolution(5, 1) == (320, 240) && ThermalrightLcd.Resolution(99, 0) == (480, 480), "разрешение экрана");
        var layout = new LcdLayout("0", [new("clock", 10, 10, 1, "#ffffff"), new("music", 15, 164, 1, "#ffffff")]);
        layout.Validate([]);
        Check(layout.Has("music") && layout.Has("clock"), "источники виджетов");
        Check(Throws(() => (layout with { Background = "../unknown" }).Validate([])), "неизвестный фон");
        using (var panel = new PanelRenderer(layout))
        using (var stream = new MemoryStream(panel.Draw(new PanelData(Track: "Проверка"), DateTime.Now)))
        using (var image = new Bitmap(stream))
            Check(image.Size == new Size(320, 240), "кадр конструктора");
        using (var music = new PanelRenderer(new LcdLayout("test", [new("music", 15, 164, 1, "#ffffff")])))
        using (var empty = new PanelRenderer(new LcdLayout("test", [])))
        {
            var now = DateTime.Now;
            var background = empty.Draw(new(), now);
            empty.MatchLighting = true;
            empty.Draw(new(Sky: new Sky("Ясно", 15, 0)), now);
            Check(empty.Accent == 0, "медиа не меняют подсветку");
            Check(!music.Draw(new(Track: "Трек", PlayingSince: 1), now).SequenceEqual(background), "музыка при воспроизведении");
            Check(music.Draw(new(), now).SequenceEqual(background), "скрытие музыки после остановки");
        }
        foreach (var bg in new[] { "0", "1", "2" })
        {
            using var landscape = new PanelRenderer(new LcdLayout(bg, [], Atmosphere: true));
            var clear = new PanelData(Sky: new Sky("Ясно", -7, 6 * 3600));
            var noon = new DateTime(2026, 12, 14, 6, 12, 0, DateTimeKind.Utc);
            double Brightness(DateTime date)
            {
                using var stream = new MemoryStream(landscape.Draw(clear, date));
                using var frame = new Bitmap(stream);
                double total = 0;
                for (int y = 4; y < frame.Height; y += 8)
                    for (int x = 4; x < frame.Width; x += 8)
                        total += frame.GetPixel(x, y).GetBrightness();
                return total;
            }
            Check(Brightness(noon) > 1.5 * Brightness(noon.AddHours(12)), "ясный день ярче ночи " + bg);
            Check(landscape.Accent == 0, "подбор цвета выключен");
            landscape.MatchLighting = true;
            landscape.Draw(clear, noon);
            int day = landscape.Accent;
            landscape.Draw(clear, noon.AddHours(12));
            Check(day != 0 && landscape.Accent != 0 && day != landscape.Accent, "дневная и ночная подсветка " + bg);
            landscape.Draw(new(Sky: new Sky("Дождь", 10, 21600)), noon);
            Check(landscape.Accent != day, "дождь меняет подсветку " + bg);
            using var plain = new PanelRenderer(new LcdLayout(bg, [])) { MatchLighting = true };
            plain.Draw(clear, noon);
            Check(plain.Accent == 0, "обычный фон не меняет подсветку " + bg);
        }
        using (var weather = new PanelRenderer(new LcdLayout("1", [], Atmosphere: true)) { MatchLighting = true })
        {
            var frames = new HashSet<string>();
            string[] conditions = ["Ясно", "Облачно", "Дождь", "Гроза", "Снег", "Туман"];
            int[] times = [6, 10, 18, 21];
            for (int row = 0; row < conditions.Length; row++)
                for (int col = 0; col < times.Length; col++)
                {
                    var sky = new Sky(conditions[row], 5, 21600);
                    var now = new DateTime(2026, 12, 14, times[col]-6, 0, 0, DateTimeKind.Utc);
                    Check(PanelRenderer.WeatherIndex(sky, now) == row*4 + col, "фон по местному времени");
                    var jpeg = weather.Draw(new(Sky: sky), now);
                    Check(weather.Accent != 0 && frames.Add(Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(jpeg))), "уникальный фон и RGB");
                    int accent = weather.Accent;
                    var rotated = weather.Draw(new(Sky: sky), now, upsideDown: true);
                    using var upright = new Bitmap(new MemoryStream(jpeg));
                    using var flipped = new Bitmap(new MemoryStream(rotated));
                    Check(Math.Abs(upright.GetPixel(60, 45).GetBrightness() -
                        flipped.GetPixel(259, 194).GetBrightness()) < .08, "поворот экрана на 180°");
                    var later = weather.Draw(new(Sky: sky), now.AddMilliseconds(240));
                    Check(PanelRenderer.WeatherDelay(row*4 + col) > 0 && !jpeg.SequenceEqual(later), $"анимация пейзажа {row} {col}");
                    Check(weather.Accent == accent, "постоянная подсветка во время осадков");
                }
        }
        string scenes = Path.Combine(AppContext.BaseDirectory, "wwwroot", "scenes");
        var index = DiskIndex.Scan(scenes, default, _ => { });
        Check(index.Files >= 3 && index.Bytes > 0, "сканирование файлов");
        foreach (string mode in new[] { "tree", "files", "types" })
            Check(index.Query(0, mode, "", null, "size", 0, default).Total == index.Bytes, "размеры " + mode);
        Check(Throws(() => DiskIndex.Scan(scenes, new CancellationToken(true), _ => { })), "отмена сканирования");
        var temp = Directory.CreateTempSubdirectory("PulseDiskTest-");
        try
        {
            var sub = temp.CreateSubdirectory("folder");
            string sample = Path.Combine(sub.FullName, "sample.txt");
            File.WriteAllText(sample, "test");
            File.WriteAllText(Path.Combine(sub.FullName, "other.txt"), "1");
            var disk = DiskIndex.Scan(temp.FullName, default, _ => { });
            var file = disk.Query(0, "files", "sample", null, "size", 0, default).Rows.Single();
            Check(Throws(() => disk.CheckedPath(0, temp.FullName)), "защита корня");
            foreach (var bad in new[] { @"..\escape", "NUL.txt", "other.txt", "test." })
                Check(Throws(() => disk.Rename(file.Id, sample, bad)), "запрет переименования " + bad);
            disk.Rename(file.Id, sample, "новое.log");
            Check(File.Exists(disk.FullPath(file.Id)) && !File.Exists(sample), "переименование файла");
            disk.Rename(1, sub.FullName, "renamed");
            Check(File.Exists(disk.FullPath(file.Id)), "путь после переименования папки");
            string renamed = disk.FullPath(file.Id);
            string copy = Path.Combine(temp.FullName,"copy.txt");
            File.Copy(renamed,copy);
            File.WriteAllText(Path.Combine(temp.FullName,"same-size.txt"),"xxxx");
            var duplicateIndex = DiskIndex.Scan(temp.FullName,default,_=>{});
            var duplicate = duplicateIndex.Query(0,"files","copy",null,"size",0,default).Rows.Single();
            Check(Throws(()=>duplicateIndex.FindCopies(0,new CancellationToken(true),_=>{})),"отмена поиска дубликатов");
            duplicateIndex.FindCopies(0,default,_=>{});
            duplicateIndex.VerifyCopy(duplicate.Id,copy);
            File.WriteAllText(renamed,"edit");
            Check(Throws(()=>duplicateIndex.VerifyCopy(duplicate.Id,copy)),"защита последней копии");
            disk.Remove(file.Id);
            Check(disk.Bytes == 1 && disk.Files == 1, "размер после удаления файла из индекса");
            disk.Remove(1);
            foreach (var mode in new[] { "tree", "files", "types" })
                Check(disk.Folders == 1 && disk.Query(0, mode, "", null, "size", 0, default).Count == 0, "удаление поддерева " + mode);
            TestWeather(Path.Combine(temp.FullName,"weather.json")).GetAwaiter().GetResult();
        }
        finally { temp.Delete(true); }

        Console.WriteLine("selftest ok");
        return 0;
    }

    sealed class WeatherStub : HttpMessageHandler
    {
        public int Requests;
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken token)
        {
            Requests++;
            var body = request.RequestUri!.AbsolutePath.EndsWith("search")
                ? """{"results":[{"latitude":42.87,"longitude":74.59}]}"""
                : """{"current":{"temperature_2m":-4,"weather_code":3},"utc_offset_seconds":21600}""";
            return Task.FromResult(new HttpResponseMessage { Content = new StringContent(body) });
        }
    }

    static async Task TestWeather(string path)
    {
        var stub = new WeatherStub();
        using var client = new HttpClient(stub);
        using var stop = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        using var changed = new SemaphoreSlim(0);
        var messages = System.Threading.Channels.Channel.CreateUnbounded<string>();
        bool connected = false;
        Task Run() => PanelFeeds.WatchWeather("Бишкек", (text, _) => messages.Writer.TryWrite(text), stop.Token,
            client, path, () => Volatile.Read(ref connected), changed);
        async Task Expect(string part, int requests)
        {
            string text = await messages.Reader.ReadAsync(stop.Token);
            if (!text.Contains(part) || stub.Requests != requests)
                throw new Exception($"weather selftest: {text}, requests={stub.Requests}");
        }
        var worker = Run();
        await Expect("Нет сети", 0);
        Volatile.Write(ref connected, true);
        changed.Release();
        await Expect("Облачно", 2);
        Volatile.Write(ref connected, false);
        changed.Release();
        await Expect("Бишкек · ", 2);
        Volatile.Write(ref connected, true);
        changed.Release();
        await Expect("Облачно", 3);
        stop.Cancel();
        try { await worker; } catch (OperationCanceledException) { }
    }
}

/// <summary>Fan curve: points "temp:percent", temps strictly rising, percent 0..100. One point = fixed speed.</summary>
/// <summary>Average of the readings over the last windowMs: a short spike (opening a program) doesn't rev the fans.</summary>
sealed class Smoother(long windowMs)
{
    readonly Queue<(long T, float V)> q = new();
    public float Add(long nowMs, float v)
    {
        q.Enqueue((nowMs, v));
        while (q.Peek().T < nowMs - windowMs) q.Dequeue();
        return q.Average(x => x.V);
    }
}

static class Curve
{
    public static float[][] Parse(string text)
    {
        var points = text.Split(' ', StringSplitOptions.RemoveEmptyEntries).Select(pt =>
        {
            var tp = pt.Split(':');
            if (tp.Length != 2 || !float.TryParse(tp[0], CultureInfo.InvariantCulture, out var t) || !float.TryParse(tp[1], CultureInfo.InvariantCulture, out var pct))
                throw new FormatException($"«{pt}» — нужно температура:процент, например 50:40");
            if (pct is < 0 or > 100) throw new FormatException($"«{pt}» — процент от 0 до 100");
            return new[] { t, pct };
        }).ToArray();
        if (points.Length == 0) throw new FormatException("кривая пустая");
        for (int i = 1; i < points.Length; i++)
            if (points[i][0] <= points[i - 1][0]) throw new FormatException("температуры в кривой должны расти");
        return points;
    }

    /// <summary>Same curve, no point below min % (a fan that stops under min never stops).</summary>
    public static string Floor(string text, float min) => Format([.. Parse(text).Select(p => new[] { p[0], Math.Max(p[1], Math.Min(min, 100)) })]);

    public static string Format(float[][] c) => string.Join(' ', c.Select(p => FormattableString.Invariant($"{p[0]}:{p[1]}")));

    public static float Interp(float[][] c, float t)
    {
        if (t <= c[0][0]) return c[0][1];
        for (int i = 1; i < c.Length; i++)
            if (t <= c[i][0])
                return c[i - 1][1] + (c[i][1] - c[i - 1][1]) * (t - c[i - 1][0]) / (c[i][0] - c[i - 1][0]);
        return c[^1][1];
    }
}

record Config(int IntervalMs, FanRule[] Fans, string? Preset = null, RgbState? Rgb = null, FanProfile[]? Profiles = null, RgbState? RgbPrev = null,
                     LcdItem[]? LcdItems = null, string? LcdMedia = null, int LcdRotation = 0, bool Autostart = true,
                     NightMode? Night = null, TempRgb? TempColor = null, bool DarkWhenLocked = true,
                     LcdDesign? Design = null, Dictionary<string, LcdDesign>? Layouts = null, bool WeatherRgb = false);

/// <summary>From..To (may cross midnight): fans on Preset, lighting off, AIO screen on its logo. Day state comes back after.</summary>
record NightMode(bool Enabled = false, string From = "23:00", string To = "08:00", string Preset = "silent", bool RgbOff = true, bool LcdOff = true);

/// <summary>Lighting color follows CPU temperature: blue at Min °C → red at Max °C.</summary>
record TempRgb(bool Enabled = false, int Min = 40, int Max = 85);

static class Auto
{
    /// <summary>Hue 220 (blue) → 0 (red), in 32 steps so the board isn't rewritten for every tenth of a degree.</summary>
    public static (byte R, byte G, byte B) TempColor(float t, int min, int max)
    {
        var k = Math.Round(Math.Clamp((t - min) / Math.Max(1f, max - min), 0, 1) * 32) / 32;
        var h = 220 * (1 - k) / 60;
        byte f(double n) { var x = (n + h) % 6; return (byte)Math.Round(255 * (1 - Math.Max(0, Math.Min(Math.Min(x, 4 - x), 1)))); }
        return (f(5), f(3), f(1));
    }
}
record LcdItem(string Id, string Name, bool Bounce = false, double Speed = 1);
record FanProfile(string Id, string Name, FanRule[] Fans);
record FanRule(string Control, string Sensor, string Curve);
record RgbState(byte Effect, int Speed, int Brightness, string Color, bool Rainbow);
