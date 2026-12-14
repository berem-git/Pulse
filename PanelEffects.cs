using System.Drawing.Imaging;
using System.Drawing.Drawing2D;

record Sky(string Condition, double Temperature, int Offset);

sealed partial class PanelRenderer
{
    readonly bool animateWidgets;
    Bitmap? layer, previousFrame;
    public void TransitionFrom(byte[]? jpeg)
    {
        if (!animateWidgets || jpeg == null) return;
        using var buffer = new MemoryStream(jpeg);
        using var frame = Image.FromStream(buffer);
        previousFrame = new Bitmap(frame);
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

    static void DrawSky(Graphics g, Bitmap source, Sky? sky, DateTime now)
    {
        int hour = sky == null ? now.Hour : now.ToUniversalTime().AddSeconds(sky.Offset).Hour;
        bool night = hour < 6 || hour >= 21;
        bool wet = sky?.Condition is "Дождь" or "Гроза";
        bool snow = sky?.Condition == "Снег";
        bool cloud = sky?.Condition is "Облачно" or "Туман" || wet || snow;
        var tint = hour switch
        {
            >= 6 and < 10 => Color.FromArgb(255, 164, 119),
            >= 10 and < 18 => Color.FromArgb(63, 176, 245),
            >= 18 and < 21 => Color.FromArgb(255, 97, 100),
            _ => Color.FromArgb(34, 36, 115)
        };
        if (sky?.Temperature >= 30 && !wet) tint = Color.FromArgb(255, 137, 36);
        var bounds = new Rectangle(0, 0, 320, 240);
        g.DrawImageUnscaled(source, 0, 0);
        using var light = new LinearGradientBrush(bounds, Color.FromArgb(night ? 100 : 125, tint), Color.FromArgb(12, tint), 90f);
        g.FillRectangle(light, bounds);
        if (sky?.Temperature >= 30 && !wet && !night)
        {
            using var glow = new GraphicsPath();
            glow.AddEllipse(10, 18, 300, 180);
            using var halo = new PathGradientBrush(glow) { CenterColor = Color.FromArgb(160, 255, 224, 91), SurroundColors = [Color.Transparent] };
            g.FillPath(halo, glow);
        }
        if (cloud)
        {
            using var haze = new LinearGradientBrush(bounds, Color.FromArgb(wet ? 175 : 110, 44, 58, 83), Color.Transparent, 90f);
            g.FillRectangle(haze, bounds);
            using var mist = new SolidBrush(Color.FromArgb(13, 214, 228, 241));
            for (int i = 0; i < 34; i++)
                g.FillEllipse(mist, i * 83 % 400 - 90, 30 + i * 29 % 65, 90 + i % 4 * 19, 10 + i % 6 * 3);
        }
        if (snow || wet)
        {
            using var rain = new Pen(Color.FromArgb(105, 194, 226, 255), .8f);
            using var flake = new SolidBrush(Color.FromArgb(184, 235, 245, 255));
            int tick = (int)(Environment.TickCount64 / 500 % 240);
            for (int i = 0; i < 90; i++)
            {
                int y = (i * 47 + tick * (snow ? 1 : 11)) % 240, x = (i * 107 + i * i + (snow ? 0 : 320 - y / 3)) % 320;
                if (snow) g.FillEllipse(flake, x, y, 1 + i % 2, 1 + i % 2);
                else g.DrawLine(rain, x, y, x - 2, y + 7);
            }
        }
        else if (night && !cloud)
            for (int i = 0; i < 32; i++) g.FillEllipse(Brushes.White, i * 107 % 317, i * 37 % 85, 1, 1);
        using var shade = new LinearGradientBrush(new Rectangle(0, 0, 320, 85), Color.FromArgb(100, 4, 8, 26), Color.Transparent, 90f);
        g.FillRectangle(shade, 0, 0, 320, 85);
    }
}
