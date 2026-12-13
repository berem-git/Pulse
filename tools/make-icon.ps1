# Draws the app icon (pulse line inside an accent-gradient ring) -> app.ico (16..256 px) and wwwroot\icon.png.
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @"
using System; using System.Drawing; using System.Drawing.Drawing2D; using System.IO;
public static class IconArt {
    // small: heavier strokes, so the 16-24 px sizes stay readable in the tray
    public static Bitmap Draw(bool small) {
        const int S = 256; var bmp = new Bitmap(S, S);
        using (var g = Graphics.FromImage(bmp)) {
        g.SmoothingMode = SmoothingMode.AntiAlias; g.Clear(Color.Transparent);
        // rounded dark tile
        using (var path = new GraphicsPath()) {
            int r = 56, m = small ? 0 : 8; var rc = new Rectangle(m, m, S - 2 * m, S - 2 * m);
            path.AddArc(rc.X, rc.Y, r, r, 180, 90); path.AddArc(rc.Right - r, rc.Y, r, r, 270, 90);
            path.AddArc(rc.Right - r, rc.Bottom - r, r, r, 0, 90); path.AddArc(rc.X, rc.Bottom - r, r, r, 90, 90); path.CloseFigure();
            using (var bg = new LinearGradientBrush(rc, Color.FromArgb(255, 34, 38, 60), Color.FromArgb(255, 10, 11, 20), 60f)) g.FillPath(bg, path);
        }
        // ring in the app accent gradient (--accent in wwwroot\index.html)
        if (small) { g.TranslateTransform(S / 2f, S / 2f); g.ScaleTransform(1.2f, 1.2f); g.TranslateTransform(-S / 2f, -S / 2f); }
        float R = 84, ringW = small ? 28 : 20, lineW = small ? 24 : 14;
        using (var accent = new LinearGradientBrush(new Point(40, 40), new Point(216, 216), Color.Black, Color.Black)) {
            accent.InterpolationColors = new ColorBlend {
                Colors = new[] { Color.FromArgb(255, 61, 119), Color.FromArgb(166, 77, 255), Color.FromArgb(47, 212, 255) },
                Positions = new[] { 0f, .5f, 1f } };
            using (var pen = new Pen(accent, ringW)) g.DrawEllipse(pen, S / 2f - R, S / 2f - R, 2 * R, 2 * R);
        }
        // pulse line
        using (var pen = new Pen(Color.FromArgb(255, 242, 244, 255), lineW) { StartCap = LineCap.Round, EndCap = LineCap.Round, LineJoin = LineJoin.Round })
            g.DrawLines(pen, new[] { new PointF(76, 132), new PointF(104, 132), new PointF(118, 96), new PointF(138, 164), new PointF(152, 132), new PointF(180, 132) });
        }
        return bmp;
    }
    public static byte[] Png(Bitmap src, int size) {
        using (var b = new Bitmap(size, size)) {
        using (var g = Graphics.FromImage(b)) { g.InterpolationMode = InterpolationMode.HighQualityBicubic; g.SmoothingMode = SmoothingMode.AntiAlias; g.DrawImage(src, 0, 0, size, size); }
        using (var ms = new MemoryStream()) { b.Save(ms, System.Drawing.Imaging.ImageFormat.Png); return ms.ToArray(); }
        }
    }
    public static void Save(string ico, string png) {
        using (var art = Draw(false)) using (var tiny = Draw(true)) {
        int[] sizes = { 16, 20, 24, 32, 40, 48, 64, 128, 256 };
        var images = Array.ConvertAll(sizes, s => Png(s <= 24 ? tiny : art, s));
        using (var w = new BinaryWriter(File.Create(ico))) {
        w.Write((short)0); w.Write((short)1); w.Write((short)sizes.Length);
        int offset = 6 + 16 * sizes.Length;
        for (int i = 0; i < sizes.Length; i++) {
            w.Write((byte)(sizes[i] % 256)); w.Write((byte)(sizes[i] % 256)); w.Write((byte)0); w.Write((byte)0);
            w.Write((short)1); w.Write((short)32); w.Write(images[i].Length); w.Write(offset); offset += images[i].Length;
        }
        foreach (var img in images) w.Write(img);
        }
        File.WriteAllBytes(png, Png(art, 256));
        }
    }
}
"@
$root = Split-Path $PSScriptRoot
New-Item -ItemType Directory -Force (Join-Path $root 'wwwroot') | Out-Null
[IconArt]::Save((Join-Path $root 'app.ico'), (Join-Path $root 'wwwroot\icon.png'))
"ok"
