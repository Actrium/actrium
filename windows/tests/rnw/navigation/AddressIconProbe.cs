extern alias host;
using host::Actrium.Windows;

internal static partial class Program
{
    private static void VerifyAddressIcons()
    {
        char[] icons = [BrowserGlyphs.Reload, BrowserGlyphs.BookmarkStar,
            BrowserGlyphs.BookmarkStarFilled, BrowserGlyphs.Stop];
        foreach (var family in BrowserTheme.GlyphFontFamilies)
        {
            foreach (var dpi in new[] { 96, 120, 144, 168, 192 })
            {
                using var font = new Font(family, BrowserGlyphs.GlyphPointSize * dpi / 72f, GraphicsUnit.Pixel);
                if (font.Name != family)
                    continue;

                foreach (var icon in icons)
                    VerifyAddressIcon(font, dpi, icon);
            }
        }
    }

    private static void VerifyAddressIcon(Font font, int dpi, char icon)
    {
        var width = BrowserTheme.Metrics.Scale(22, dpi);
        var height = BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.TabRowHeight, dpi) - BrowserTheme.Metrics.Scale(6, dpi);
        using var button = new BrowserThemedButton
        {
            Size = new Size(width, height),
            CircularHover = true,
            IsActive = true,
            RestingBackground = Color.White,
            EnabledForeground = Color.Black,
            Text = icon.ToString(),
            Font = font,
        };
        using var image = new Bitmap(width, height);
        button.DrawToBitmap(image, button.ClientRectangle);
        // Separate black ink from the light button surface, then the surface from white.
        VerifyCentered(128, "icon");
        VerifyCentered(241, "circle");

        void VerifyCentered(int threshold, string part)
        {
            var ink = Rectangle.Empty;
            for (var y = 0; y < height; y++)
            {
                for (var x = 0; x < width; x++)
                {
                    if (image.GetPixel(x, y) is { A: > 0 } color && color.G < threshold)
                    {
                        var pixel = new Rectangle(x, y, 1, 1);
                        ink = ink.IsEmpty ? pixel : Rectangle.Union(ink, pixel);
                    }
                }
            }

            var dx = ink.Left - (width - ink.Right);
            var dy = ink.Top - (height - ink.Bottom);
            if (ink.IsEmpty || Math.Abs(dx) > 1 || Math.Abs(dy) > 1)
                throw new InvalidOperationException(
                    $"{font.Name} U+{(int)icon:X4} at {dpi} DPI: {part} {ink} in {button.Size}.");
        }
    }
}
