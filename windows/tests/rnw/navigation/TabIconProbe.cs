extern alias host;
using host::Actrium.Windows;

internal static partial class Program
{
    private static void VerifyTabIcons()
    {
        using var toolbar = new BrowserToolbar();
        toolbar.SuspendLayout();
        foreach (var dpi in new[] { 96, 120, 144, 192 })
        {
            VerifyTabIcon(toolbar, BrowserGlyphs.NewTab, dpi, 12);
            VerifyTabIcon(toolbar, BrowserGlyphs.TabOverview, dpi, 13);
        }
    }

    private static void VerifyTabIcon(BrowserToolbar toolbar, char glyph, int dpi, int expectedSize)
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

        var size = expectedSize * dpi / 96.0;
        if (total == 0 || Math.Abs(dx / total) > 0.2 || Math.Abs(dy / total) > 0.2 ||
            Math.Abs(bounds.Width - size) > 1 || Math.Abs(bounds.Height - size) > 1)
            throw new InvalidOperationException(
                $"Tab icon U+{(int)glyph:X} at {dpi} DPI: {bounds}, offset ({dx / total:F2}, {dy / total:F2}).");
    }
}
