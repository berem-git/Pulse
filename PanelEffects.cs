using System.Drawing.Imaging;
using System.Drawing.Drawing2D;

record Sky(string Condition, double Temperature, int Offset);

sealed partial class PanelRenderer
{
    readonly bool animateWidgets;
    Bitmap? layer, previousFrame;
    public void TransitionFrom(byte[]? jpeg, bool upsideDown = false)
    {
        if (!animateWidgets || jpeg == null) return;
        using var buffer = new MemoryStream(jpeg);
        using var frame = Image.FromStream(buffer);
        previousFrame = new Bitmap(frame);
        if (upsideDown) previousFrame.RotateFlip(RotateFlipType.Rotate180FlipNone);
    }
    PanelData? music;
    long lastFrame;
    float entrance, volume;
    public bool Fading { get; private set; }

    void DrawWidgets(Graphics g, PanelData data, DateTime now)
    {
        long ms = Environment.TickCount64;
        float step = lastFrame == 0 ? .08f : Math.Clamp((ms - lastFrame) / 700f, 0, .25f);
        lastFrame = ms;
        entrance = animateWidgets ? Math.Min(1, entrance + step) : 1;
        bool playing = !string.IsNullOrWhiteSpace(data.Track);
        if (playing) music = data;
        volume = animateWidgets ? Math.Clamp(volume + (playing ? step : -step), 0, 1) : playing ? 1 : 0;
        if (volume == 0) music = null;
        Fading = entrance < 1 || volume is > 0 and < 1;
        foreach (var w in layout.Widgets)
        {
            float t = w.Kind == "music" ? volume : entrance;
            float alpha = w.Opacity * t * t * (3 - 2 * t);
            if (alpha <= 0) continue;
            var value = w.Kind == "music" ? music ?? data : data;
            if (alpha >= 1) { DrawWidget(g, w, value, now); continue; }
            layer ??= new Bitmap(320, 240);
            using (var overlay = Graphics.FromImage(layer))
            {
                overlay.Clear(Color.Transparent);
                overlay.TextRenderingHint = System.Drawing.Text.TextRenderingHint.AntiAliasGridFit;
                DrawWidget(overlay, w, value, now);
            }
            using var attr = new ImageAttributes();
            attr.SetColorMatrix(new ColorMatrix { Matrix33 = alpha });
            g.DrawImage(layer, new Rectangle(0, 0, 320, 240), 0, 0, 320, 240, GraphicsUnit.Pixel, attr);
        }
        if (previousFrame != null)
        {
            if (entrance >= 1) { previousFrame.Dispose(); previousFrame = null; }
            else
            {
                using var transition = new ImageAttributes();
                transition.SetColorMatrix(new ColorMatrix { Matrix33 = 1 - entrance });
                g.DrawImage(previousFrame, new Rectangle(0, 0, 320, 240), 0, 0, 320, 240, GraphicsUnit.Pixel, transition);
            }
        }
    }

    // The approved sheet has uneven column widths. Skip the thin separators on all sides.
    public static readonly int[] WeatherX = [0, 284, 591, 873, 1182];
    public static readonly int[] WeatherY = [0, 221, 443, 665, 887, 1109, 1330];
    static readonly Lazy<Bitmap> weatherSheet = new(() =>
        new Bitmap(Path.Combine(AppContext.BaseDirectory, "wwwroot", "weather", "landscapes.png")));
    Bitmap? weatherFrame, stormBase;
    int weatherIndex = -1;
    public static int WeatherIndex(Sky? sky, DateTime now)
    {
        int hour = sky == null ? now.Hour : now.ToUniversalTime().AddSeconds(sky.Offset).Hour;
        int column = hour switch { >= 6 and < 10 => 0, >= 10 and < 18 => 1, >= 18 and < 21 => 2, _ => 3 };
        int row = sky?.Condition switch
        {
            "Облачно" => 1, "Дождь" => 2, "Гроза" => 3, "Снег" => 4, "Туман" => 5, _ => 0
        };
        return row * 4 + column;
    }

    public bool MatchLighting { get; set; }
    public int Accent { get; private set; }


    // Sample only the landscape. Emphasize colourful areas and skip the dark foreground.
    int LandscapeAccent()
    {
        double r = 0, g = 0, b = 0;
        for (int y = 8; y < 176; y += 12)
            for (int x = 8; x < 320; x += 16)
            {
                var c = canvas.GetPixel(x, y);
                int chroma = Math.Max(c.R, Math.Max(c.G, c.B)) - Math.Min(c.R, Math.Min(c.G, c.B));
                r += c.R * chroma;
                g += c.G * chroma;
                b += c.B * chroma;
            }
        double peak = Math.Max(r, Math.Max(g, b));
        double floor = Math.Min(r, Math.Min(g, b)) * .8;
        if (peak == 0) return 0xffffff;
        int Channel(double value) => (int)Math.Round(255 * (value - floor) / (peak - floor));
        return Channel(r) << 16 | Channel(g) << 8 | Channel(b);
    }

    public static int WeatherDelay(int index) => index switch
    {
        >= 8 and < 20 => 80,
        >= 0 and < 24 => 200,
        _ => 0
    };

    static void LoadTile(Bitmap target, int index)
    {
        int x = index % 4, y = index / 4;
        var sheet = weatherSheet.Value;
        using var frame = Graphics.FromImage(target);
        frame.InterpolationMode = InterpolationMode.HighQualityBicubic;
        lock (sheet)
            frame.DrawImage(sheet, new Rectangle(0, 0, 320, 240), WeatherX[x]+3, WeatherY[y]+3,
                WeatherX[x+1]-WeatherX[x]-6, WeatherY[y+1]-WeatherY[y]-6, GraphicsUnit.Pixel);
    }

    void DrawSky(Graphics g, Sky? sky, DateTime now)
    {
        int index = WeatherIndex(sky, now);
        if (index != weatherIndex)
        {
            weatherFrame ??= new Bitmap(320, 240, PixelFormat.Format24bppRgb);
            // Rain and snow in the original tiles are baked in. Use clean skies instead.
            int col = index % 4;
            LoadTile(weatherFrame, (index / 4) switch
            {
                2 => 4 + col,
                4 => 20 + col,
                _ => index
            });
            if (index / 4 == 4)
            {
                using var snow = Graphics.FromImage(weatherFrame);
                using var banks = new Bitmap(Path.Combine(AppContext.BaseDirectory, "wwwroot", "weather", "banks.png"));
                snow.DrawImage(banks, new Rectangle(0, 144, 320, 96), 0, col * 96, 320, 96, GraphicsUnit.Pixel);
            }
            if (index / 4 == 3)
            {
                stormBase ??= new Bitmap(320, 240, PixelFormat.Format24bppRgb);
                LoadTile(stormBase, index - 8);
                using var dark = Graphics.FromImage(stormBase);
                using var shade = new SolidBrush(Color.FromArgb(92, 13, 20, 49));
                dark.FillRectangle(shade, 0, 0, 320, 240);
            }
            weatherIndex = index;
            Accent = 0;
        }
        g.Clear(Color.Black);
        g.DrawImageUnscaled(weatherFrame!, 0, 0);
        if (MatchLighting && Accent == 0)
        {
            g.Flush();
            Accent = LandscapeAccent();
        }
        // Keep all motion below the widgets and outside the RGB sample.
        double t = now.TimeOfDay.TotalSeconds;
        switch (index / 4)
        {
            case 0: Reflection(g, t, index == 3); break;
            case 1: Drift(g, t, false); break;
            case 2: Rain(g, t); break;
            case 3: Lightning(g, t); Rain(g, t); break;
            case 4: Snow(g, t); break;
            case 5: Drift(g, t, true); break;
        }
    }

    static void Reflection(Graphics g, double t, bool night)
    {
        using var light = new SolidBrush(Color.White);
        for (int i = 0; i < 54; i++)
        {
            double phase = t * (1.5 + i % 5 * .26) + i * 4.3;
            float shimmer = (float)Math.Pow(.5 + .5 * Math.Sin(phase), 3);
            if (shimmer < .05f) continue;
            float y = 152 + i * 37 % 83;
            float x = 177 + (i * 53 % 83 - 41) * (y - 90) / 150 + 5 * (float)Math.Cos(phase);
            light.Color = Color.FromArgb((int)(185 * shimmer), 255, 248, 211);
            g.FillRectangle(light, x, y, 3 + 13 * shimmer, 1.2f);
            if (night && i < 32)
                g.FillEllipse(light, i * 107 % 317, i * 37 % 83, 1.7f, 1.7f);
        }
    }

    Bitmap? mist;
    static Bitmap MistSprite()
    {
        var sprite = new Bitmap(180, 40, PixelFormat.Format32bppPArgb);
        using var g = Graphics.FromImage(sprite);
        using var shape = new GraphicsPath();
        shape.AddEllipse(0, 0, 180, 40);
        using var glow = new PathGradientBrush(shape)
        {
            CenterColor = Color.FromArgb(83, 227, 236, 255),
            SurroundColors = [Color.FromArgb(0, 227, 236, 255)]
        };
        g.FillPath(glow, shape);
        return sprite;
    }

    void Drift(Graphics g, double t, bool fog)
    {
        mist ??= MistSprite();
        for (int i = 0; i < 11; i++)
        {
            float x = (float)((i * 139 + t * (5 + i % 4 * 2)) % 520) - 190;
            float y = (fog ? 103 + i * 13 % 50 : i * 37 % 80 - 17) + 4 * (float)Math.Sin(t * .5 + i);
            if (fog && i % 2 == 0) x = 140 - x;
            g.DrawImage(mist, x, y, 180, fog ? 18 + i % 3 * 5 : 42 + i % 3 * 8);
        }
        Reflection(g, t, false);
    }

    void Lightning(Graphics g, double t)
    {
        // Reveal the original bolt and its reflection together, then let the light fade.
        double cycle = t % 29;
        double age = cycle switch { >= 22 => cycle - 22, >= 13 => cycle - 13, >= 6 => cycle - 6, _ => cycle };
        if (age >= 1.2) { g.DrawImageUnscaled(stormBase!, 0, 0); return; }
        double glow = age < .12 ? age / .12 : Math.Exp(-4 * (age - .12));
        using var fade = new ImageAttributes();
        fade.SetColorMatrix(new ColorMatrix { Matrix33 = (float)(1 - glow) });
        g.DrawImage(stormBase!, new Rectangle(0, 0, 320, 240), 0, 0, 320, 240, GraphicsUnit.Pixel, fade);
    }

    static void Rain(Graphics g, double t)
    {
        using var far = new Pen(Color.FromArgb(82, 188, 222, 255), .85f);
        using var near = new Pen(Color.FromArgb(154, 215, 238, 255), 1.1f);
        for (int i = 0; i < 128; i++)
        {
            bool close = i % 3 == 0;
            double travel = t * (close ? 192 : 114);
            float y = (float)((i * 71 + travel) % 258) - 16;
            float x = (float)((i * 137 + i*i*3 - travel * .32) % 344 + 344) % 344 - 10;
            float length = close ? 14 : 8;
            g.DrawLine(close ? near : far, x, y, x - length * .32f, y + length);
        }
        for (int i = 0; i < 12; i++)
        {
            double phase = t * 1.3 + i * .37;
            float r = (float)(phase % 1) * 6;
            float x = 92 + (i * 97 + (int)phase * 71) % 136;
            float y = 154 + i * 31 % 74;
            far.Color = Color.FromArgb((int)(148 - r * 24), 204, 233, 255);
            g.DrawEllipse(far, x - r, y - r / 4, 2*r, r / 2);
        }
    }

    static void Snow(Graphics g, double t)
    {
        using var far = new SolidBrush(Color.FromArgb(144, 219, 238, 255));
        using var near = new SolidBrush(Color.FromArgb(226, 255, 255, 255));
        for (int i = 0; i < 144; i++)
        {
            float size = 1.2f + (i % 4) * .72f;
            float y = (float)((i * 109 + i*i*7 + t * (9 + size * 8)) % 248) - 4;
            float x = (float)((i * 73 + i*i*11 + t * size * 2 + 7 * Math.Sin(t * .9 + i)) % 336) - 8;
            g.FillEllipse(size > 2.5 ? near : far, x, y, size, size);
        }
    }
}
