using System.Text.Json;

sealed partial class MainForm
{
    readonly Dictionary<string, LcdDesign> layouts = new(StringComparer.OrdinalIgnoreCase);

    void StoreLayout(JsonElement m)
    {
        string name = m.GetProperty("name").GetString()!.Trim();
        if (name.Length is < 1 or > 48) throw new ArgumentException("Введите название оформления.");
        if (m.GetProperty("remove").GetBoolean()) layouts.Remove(name);
        else
        {
            var entry = m.GetProperty("design").Deserialize<LcdDesign>(Json)!;
            entry.Home.Validate(lcdItems);
            if (string.IsNullOrWhiteSpace(entry.City) || entry.City.Length > 80) throw new ArgumentException("Укажите город.");
            layouts[name] = entry;
        }
        Save();
        Send(new { type = "layoutList", layouts });
        Toast("Оформления обновлены");
    }

    LcdDesign? design;
    CancellationTokenSource? widgetFeed;

    void StopDesign()
    {
        widgetFeed?.Cancel();
        widgetFeed?.Dispose();
        widgetFeed = null;
        if (lcd != null) lcd.Data = new();
    }

    void ChooseMedia(string? id)
    {
        StopDesign();
        if (design != null) design = design with { Enabled = false };
        if (lcdDark) lcdBeforeDark = id;
        else LcdShow(id);
    }

    // All publication is serialized on the UI thread. Late callbacks cannot revive a retired layout.
    void Dispatch(CancellationToken token, Action action)
    {
        if (token.IsCancellationRequested || !IsHandleCreated) return;
        try { BeginInvoke(() => { if (!token.IsCancellationRequested && !IsDisposed) action(); }); }
        catch (InvalidOperationException) { }
    }

    void Feed(CancellationToken token, string name, Func<Task> work)
    {
        _ = Task.Run(async () =>
        {
            try { token.ThrowIfCancellationRequested(); await work(); }
            catch (Exception e) when (!token.IsCancellationRequested)
            {
                Dispatch(token, () => Toast(name + ". " + e.Message, true));
            }
            catch (Exception) when (token.IsCancellationRequested) { }
        });
    }

    void SyncDesign()
    {
        if (design is not { Enabled: true } d || lcd?.Size == null || lcdDark || asleep || lcd.Error != null)
        {
            if (widgetFeed != null) StopDesign();
            return;
        }
        if (widgetFeed != null) return;
        var layout = d.Home;
        widgetFeed = new();
        var token = widgetFeed.Token;
        var city = d.City;
        lcd.Data = new();
        lcd.Play(null, design: layout);
        void Update(Func<PanelData, PanelData> change) => Dispatch(token, () => lcd.Data = change(lcd.Data));
        if (layout.Has("music")) Feed(token, "Музыка", () => PanelFeeds.Music(Update, token));
        if (layout.Has("weather") || layout.BuiltIn && layout.Atmosphere) Feed(token, "Погода", () => PanelFeeds.Weather(city, (s, sky) => Update(d => d with { Weather = s, Sky = sky }), token));
    }

    void ApplyDesign(JsonElement m)
    {
        var next = m.GetProperty("design").Deserialize<LcdDesign>(Json) ?? throw new FormatException();
        next.Home.Validate(lcdItems);
        if (string.IsNullOrWhiteSpace(next.City) || next.City.Length > 80) throw new FormatException("Введите название города.");
        if (!next.Home.BuiltIn && next.Home.Widgets.Length == 0)
        {
            design = next;
            ChooseMedia(next.Home.Background);
            Save();
            Send(new { type = "layoutSaved" });
            SendInit();
            Toast("Только фон. Виджеты отключены");
            return;
        }
        StopDesign();
        design = next with { Enabled = true };
        lcdBeforeDark = null;
        if (lcdDark || asleep || lcd?.Error != null) lcd?.Play(null);
        SyncDesign();
        Save();
        Send(new { type = "layoutSaved" });
        SendInit();
        Toast(lcdDark ? "Оформление сохранено до включения экрана" : "Оформление применено");
    }

    int previewVersion;
    void PreviewLayout(JsonElement m)
    {
        var layout = m.GetProperty("layout").Deserialize<LcdLayout>(Json) ?? throw new FormatException();
        layout.Validate(lcdItems);
        bool sample = m.GetProperty("sample").GetBoolean();
        int version = ++previewVersion;
        if (!sample && lcd?.DesignFrame is { } frame)
        {
            Send(new { type = "layoutPreview", image = Convert.ToBase64String(frame.Jpeg), frame.UpsideDown });
            return;
        }
        var city = m.GetProperty("city").GetString();
        var actual = lcd?.Data;
        bool currentCity = actual?.Sky != null && string.Equals(design?.City, city, StringComparison.OrdinalIgnoreCase);
        var data = sample ? new PanelData(Track: "Midnight City", Artist: "M83", Position: 43, Duration: 100,
            Weather: currentCity ? actual!.Weather : "−3° · Ясно|" + city,
            Sky: currentCity ? actual!.Sky : null) : actual ?? new PanelData();
        _ = RenderPreview(layout, data, version);
    }

    async Task RenderPreview(LcdLayout layout, PanelData data, int version)
    {
        var view = web;
        try
        {
            var image = await Task.Run(() =>
            {
                using var renderer = new PanelRenderer(layout, layout.BuiltIn ? null : Path.Combine(LcdPlayer.Dir, layout.Background + ".png"));
                return Convert.ToBase64String(renderer.Draw(data, DateTime.Now));
            });
            if (view == web && version == previewVersion) Send(new { type = "layoutPreview", image });
        }
        catch (Exception e) { if (!IsDisposed && view == web && version == previewVersion) Toast(e.Message, true); }
    }
}
