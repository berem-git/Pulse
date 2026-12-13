using System.Text.Json;

sealed partial class MainForm
{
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
        if (layout.Has("weather")) Feed(token, "Погода", () => PanelFeeds.Weather(city, s => Update(d => d with { Weather = s }), token));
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
        lcd!.Play(null);
        SyncDesign();
        Save();
        Send(new { type = "layoutSaved" });
        SendInit();
        Toast(lcdDark ? "Оформление сохранено до включения экрана" : "Оформление применено");
    }

    void PreviewLayout(JsonElement m)
    {
        var layout = m.GetProperty("layout").Deserialize<LcdLayout>(Json) ?? throw new FormatException();
        layout.Validate(lcdItems);
        bool sample = m.GetProperty("sample").GetBoolean();
        var data = sample ? new PanelData(Track: "Midnight City", Artist: "M83", Position: 43, Duration: 100,
            Weather: "−3° · Ясно|" + m.GetProperty("city").GetString()) : lcd!.Data;
        using var renderer = new PanelRenderer(layout, layout.BuiltIn ? null : Path.Combine(LcdPlayer.Dir, layout.Background + ".png"));
        Send(new { type = "layoutPreview", image = Convert.ToBase64String(renderer.Draw(data, DateTime.Now)) });
    }
}
