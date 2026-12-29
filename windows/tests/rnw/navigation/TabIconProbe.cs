extern alias host;
using host::Actrium.Windows;

internal static partial class Program
{
    private static void VerifyTabIcons()
    {
        // Original Fluent glyph ink bounds measured at 150% (144 DPI).
        const int plusPixels = 18;
        const int overviewPixels = 20;
        using var toolbar = new BrowserToolbar();
        toolbar.SuspendLayout();
        foreach (var dpi in new[] { 96, 120, 144, 192 })
        {
            VerifyTabIcon(toolbar, BrowserGlyphs.NewTab, dpi, plusPixels);
            VerifyTabIcon(toolbar, BrowserGlyphs.TabOverview, dpi, overviewPixels);
        }
    }

    private static void VerifyTabIcon(BrowserToolbar toolbar, char glyph, int dpi, int pixelsAt144Dpi)
    {
        var button = toolbar.Controls.OfType<BrowserThemedButton>().Single(b => b.Text == glyph.ToString());
        button.RestingBackground = Color.White;
        button.EnabledForeground = Color.Black;
        button.Size = new Size(BrowserToolbarLayoutPolicy.ButtonWidth(dpi),
            BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.InputHeight, dpi));
        using var image = new Bitmap(button.Width, button.Height);
        button.DrawToBitmap(image, button.ClientRectangle);
        double total = 0, dx = 0, dy = 0;
        var bounds = Rectangle.Empty;
        for (var y = 0; y < image.Height; y++)
        {
            for (var x = 0; x < image.Width; x++)
            {
                var weight = 255 - image.GetPixel(x, y).R;
                total += weight;
                dx += weight * (x + 0.5 - image.Width / 2.0);
                dy += weight * (y + 0.5 - image.Height / 2.0);
                if (weight < 64) continue;
                var pixel = new Rectangle(x, y, 1, 1);
                bounds = bounds.IsEmpty ? pixel : Rectangle.Union(bounds, pixel);
            }
        }

        // Sample the horizontal arm away from the intersection and tips.
        if (glyph == BrowserGlyphs.NewTab)
        {
            var column = image.Width / 2 - image.Height / 8;
            var thickness = Enumerable.Range(0, image.Height)
                .Sum(y => 255 - image.GetPixel(column, y).R) / 255.0;
            if (thickness < 0.9)
                throw new InvalidOperationException($"Plus stroke at {dpi} DPI is only {thickness:F2} px.");
        }

        // Allow for partial coverage at both edges when rasterizing the outline.
        var size = pixelsAt144Dpi * dpi / 144.0;
        if (total == 0 || Math.Abs(dx / total) > 0.2 || Math.Abs(dy / total) > 0.2 ||
            Math.Abs(bounds.Width - size) > 1.5 || Math.Abs(bounds.Height - size) > 1.5)
            throw new InvalidOperationException(
                $"Tab icon U+{(int)glyph:X} at {dpi} DPI: {bounds}, offset ({dx / total:F2}, {dy / total:F2}).");
    }
}
