extern alias host;
using host::Actrium.Windows;

internal static partial class Program
{
    private static void VerifyAddressIcons()
    {
        char[] icons = [BrowserGlyphs.Reload, BrowserGlyphs.BookmarkStar,
            BrowserGlyphs.BookmarkStarFilled, BrowserGlyphs.Stop, BrowserGlyphs.NewTab, BrowserGlyphs.TabOverview];
        // DrawToBitmap paints through a screen-compatible device context.
        using var screen = Graphics.FromHwnd(IntPtr.Zero);
        var cases = 0;
        foreach (var family in BrowserTheme.GlyphFontFamilies)
        {
            foreach (var dpi in new[] { 96, 120, 144, 168, 192 })
            {
                using var font = new Font(family, BrowserGlyphs.GlyphPointSize * dpi / screen.DpiY, GraphicsUnit.Point);
                if (font.Name != family)
                    continue;

                foreach (var icon in icons)
                {
                    VerifyAddressIcon(font, dpi, icon);
                    cases++;
                }
            }
        }

        if (cases == 0)
            throw new InvalidOperationException("No supported toolbar icon font was available for the address icon probe.");
    }

    private static void VerifyAddressIcon(Font font, int dpi, char icon)
    {
        var tabAction = icon is BrowserGlyphs.NewTab or BrowserGlyphs.TabOverview;
        var width = tabAction ? BrowserToolbarLayoutPolicy.ButtonWidth(dpi) : BrowserTheme.Metrics.Scale(22, dpi);
        var height = tabAction
            ? BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.InputHeight, dpi)
            : BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.TabRowHeight, dpi) - BrowserTheme.Metrics.Scale(6, dpi);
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
        if (icon == BrowserGlyphs.Stop && image.GetPixel(width / 2, height / 2).G >= 128)
            throw new InvalidOperationException($"{font.Name} at {dpi} DPI: the close icon has a gap at its center.");

        // Separate black ink from the light button surface, then the surface from white.
        if (!tabAction)
            VerifyCentered(128, "icon", 1);
        VerifyCentered(241, "circle", Math.Abs(width - height) % 2);

        void VerifyCentered(int threshold, string part, int tolerance)
        {
            var ink = MeasureInk(image, threshold);
            // The reload outline spans one em in both supported fonts.
            if (part == "icon" && icon == BrowserGlyphs.Reload
                && Math.Abs(ink.Width - BrowserGlyphs.GlyphPointSize * dpi / 72f) > 1f)
                throw new InvalidOperationException($"{font.Name} at {dpi} DPI: unexpected icon width {ink.Width}.");

            var dx = ink.Left - (width - ink.Right);
            var dy = ink.Top - (height - ink.Bottom);
            if (ink.IsEmpty || Math.Abs(dx) > tolerance || Math.Abs(dy) > tolerance)
                throw new InvalidOperationException(
                    $"{font.Name} U+{(int)icon:X4} at {dpi} DPI: {part} {ink} in {button.Size}.");
        }
    }

    private static Rectangle MeasureInk(Bitmap image, int threshold)
    {
        var ink = Rectangle.Empty;
        for (var y = 0; y < image.Height; y++)
        {
            for (var x = 0; x < image.Width; x++)
            {
                if (image.GetPixel(x, y) is { A: > 0 } color && color.G < threshold)
                {
                    var pixel = new Rectangle(x, y, 1, 1);
                    ink = ink.IsEmpty ? pixel : Rectangle.Union(ink, pixel);
                }
            }
        }
        return ink;
    }
}
