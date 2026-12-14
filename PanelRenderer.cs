using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.Globalization;

record LcdWidget(string Kind, float X, float Y, float Scale, string Color, float Opacity = 1);
record LcdLayout(string Background, LcdWidget[] Widgets, bool Grid = false, bool Fade = true, bool Atmosphere = false)
{
    public bool Has(string kind) => Widgets.Any(w => w.Kind == kind);
    public bool BuiltIn => Background is "0" or "1" or "2";
    public void Validate(List<LcdItem> library)
    {
        if (!BuiltIn && !library.Any(i => i.Id == Background)) throw new ArgumentException("Выберите доступный фон.");
        if (Widgets.Length > 3 || Widgets.Select(w => w.Kind).Distinct().Count() != Widgets.Length ||
            Widgets.Any(w => w.Kind is not ("clock" or "weather" or "music") ||
            w.X is < 0 or > 320 || w.Y is < 0 or > 240 || w.Opacity is < 0 or > 1 || w.Scale is < .5f or > 1.5f ||
            !System.Text.RegularExpressions.Regex.IsMatch(w.Color, "^#[0-9a-fA-F]{6}$")))
            throw new ArgumentException("Проверьте настройки виджетов.");
    }
}
record LcdDesign(bool Enabled, LcdLayout Home, string City);
record PanelData(string? Track = null, string? Artist = null, byte[]? Art = null, long Position = 0, long Duration = 0,
    long PlayingSince = 0, string? Weather = null, Sky? Sky = null);

// Owned by the panel thread. The normal media player never constructs a renderer.
sealed partial class PanelRenderer : IDisposable
{
    readonly LcdLayout layout;
    readonly Bitmap canvas = new(320, 240);
    readonly MemoryStream output = new(24576);
    byte[]? coverSource;
    Bitmap? cover;
    readonly Bitmap? still;
    readonly StringFormat format = new(StringFormat.GenericTypographic)
    {
        FormatFlags = StringFormatFlags.NoWrap, Trimming = StringTrimming.EllipsisCharacter
    };
    readonly Dictionary<int, Font> fonts = [];
    static readonly CultureInfo Russian = CultureInfo.GetCultureInfo("ru-RU");
    // One LCD-sized master per built-in scene, cloned for independent rendering threads.
    static readonly Dictionary<string, Bitmap> scenes = new();
    static Bitmap Scene(string id)
    {
        lock (scenes)
        {
            if (!scenes.TryGetValue(id, out var scaled))
            {
                using var image = new Bitmap(Path.Combine(AppContext.BaseDirectory, "wwwroot", "scenes", id + ".png"));
                scenes[id] = scaled = new Bitmap(image, 320, 240);
            }
            return (Bitmap)scaled.Clone();
        }
    }
    public PanelRenderer(LcdLayout layout, string? thumbnail = null, bool live = false)
    {
        animateWidgets = live && layout.Fade;
        this.layout = layout;
        if (layout.BuiltIn && !layout.Atmosphere) still = Scene(layout.Background);
        else if (thumbnail != null)
        {
            using var image = new Bitmap(thumbnail);
            still = new Bitmap(image, 320, 240);
        }
    }

    public static double Fraction(PanelData data)
    {
        if (data.Duration <= 0) return 0;
        var elapsed = data.PlayingSince == 0 ? 0 : Environment.TickCount64 - data.PlayingSince;
        return Math.Clamp((data.Position + elapsed) / (double)data.Duration, 0, 1);
    }

    public byte[] Draw(PanelData data, DateTime now, byte[]? frame = null, bool upsideDown = false)
    {
        using (var g = Graphics.FromImage(canvas))
        {
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.TextRenderingHint = System.Drawing.Text.TextRenderingHint.AntiAliasGridFit;
            if (layout.Atmosphere && layout.BuiltIn) DrawSky(g, data.Sky, now);
            else if (still != null)
            {
                g.DrawImageUnscaled(still, 0, 0);
                if (layout.BuiltIn && !layout.Atmosphere)
                {
                    double t = Environment.TickCount64 / 1100d;
                    for (int i = 1; i <= 30; i++)
                    {
                        using var star = new SolidBrush(Color.FromArgb((int)(100 + 95 * Math.Sin(i * 2.7 + t)), Color.White));
                        g.FillEllipse(star, i * 107 % 317, i * 37 % 85, 1.6f, 1.6f);
                    }
                }
            }
            else if (frame != null)
            {
                using var stream = new MemoryStream(frame);
                using var image = Image.FromStream(stream);
                g.DrawImage(image, 0, 0, 320, 240);
            }
            else g.Clear(Color.MidnightBlue);
            DrawWidgets(g, data, now);
        }
        // Encode once. The preview can undo a half-turn with CSS.
        if (upsideDown) canvas.RotateFlip(RotateFlipType.Rotate180FlipNone);
        output.SetLength(0);
        canvas.Save(output, ImageFormat.Jpeg);
        return output.ToArray();
    }

    void DrawWidget(Graphics g, LcdWidget widget, PanelData d, DateTime now)
    {
        var state = g.Save();
        g.TranslateTransform(widget.X, widget.Y);
        g.ScaleTransform(widget.Scale, widget.Scale);
        using var ink = new SolidBrush(ColorTranslator.FromHtml(widget.Color));
        using var shade = new SolidBrush(Color.FromArgb(191, 11, 10, 26));
        void Text(string value, int size, float x, float y, float width, bool right = false)
        {
            if (!fonts.TryGetValue(size, out var font))
                fonts[size] = font = new Font("Segoe UI", size, size >= 13 ? FontStyle.Bold : FontStyle.Regular, GraphicsUnit.Pixel);
            format.Alignment = right ? StringAlignment.Far : StringAlignment.Near;
            var rect = new RectangleF(x, y, width, size * 1.6f);
            g.DrawString(value, font, shade, new RectangleF(x+1,y+1,width,rect.Height), format);
            g.DrawString(value, font, ink, rect, format);
        }
        switch (widget.Kind)
        {
            case "clock":
                Text(now.ToString("HH:mm"), 43, 0, -5, 142);
                Text(now.ToString("ddd, d MMMM", Russian), 12, 3, 45, 140);
                break;
            case "weather":
                var split = (d.Weather ?? "—|Загрузка…").Split('|', 2);
                Text(split[0], split[0].Length > 11 ? 14 : split[0].Length > 9 ? 16 : 19, 0, 0, 123, true);
                Text(split.ElementAtOrDefault(1) ?? "", 12, 0, 28, 123, true);
                break;
            case "music" when !string.IsNullOrWhiteSpace(d.Track):
                if (d.Art is { Length: > 0 })
                {
                    if (!ReferenceEquals(coverSource, d.Art))
                    {
                        using var stream = new MemoryStream(d.Art);
                        using var decoded = Image.FromStream(stream);
                        cover?.Dispose();
                        cover = new Bitmap(decoded);
                        coverSource = d.Art;
                    }
                    g.DrawImage(cover!, 8, 8, 44, 44);
                }
                else Text("♫", 24, 17, 11, 34);
                Text(d.Track, 14, 61, 6, 221);
                if (!string.IsNullOrWhiteSpace(d.Artist)) Text(d.Artist, 12, 61, 26, 221);
                g.FillRectangle(Brushes.DimGray, 61, 49, 217, 2);
                g.FillRectangle(ink, 61, 49, (float)Fraction(d)*217, 2);
                break;
        }
        g.Restore(state);
    }

    public void Dispose()
    {
        foreach (var font in fonts.Values) font.Dispose();
        output.Dispose();
        cover?.Dispose();
        mist?.Dispose();
        stormBase?.Dispose(); weatherFrame?.Dispose(); previousFrame?.Dispose(); layer?.Dispose(); format.Dispose(); canvas.Dispose(); still?.Dispose();
    }
}
