using System.Drawing;

namespace Actrium.Windows;

/// <summary>
/// Available colors for tab groups (9 colors, matching macOS TabGroupColor).
/// </summary>
internal enum BrowserTabGroupColor
{
    Gray,
    Blue,
    Red,
    Yellow,
    Green,
    Pink,
    Purple,
    Cyan,
    Orange,
}

internal static class BrowserTabGroupColors
{
    public static readonly BrowserTabGroupColor[] All =
    [
        BrowserTabGroupColor.Gray,
        BrowserTabGroupColor.Blue,
        BrowserTabGroupColor.Red,
        BrowserTabGroupColor.Yellow,
        BrowserTabGroupColor.Green,
        BrowserTabGroupColor.Pink,
        BrowserTabGroupColor.Purple,
        BrowserTabGroupColor.Cyan,
        BrowserTabGroupColor.Orange,
    ];

    public static string DisplayName(BrowserTabGroupColor color) => color switch
    {
        BrowserTabGroupColor.Gray => "Gray",
        BrowserTabGroupColor.Blue => "Blue",
        BrowserTabGroupColor.Red => "Red",
        BrowserTabGroupColor.Yellow => "Yellow",
        BrowserTabGroupColor.Green => "Green",
        BrowserTabGroupColor.Pink => "Pink",
        BrowserTabGroupColor.Purple => "Purple",
        BrowserTabGroupColor.Cyan => "Cyan",
        BrowserTabGroupColor.Orange => "Orange",
        _ => "Gray",
    };

    /// <summary>
    /// Soft pastel tint matching macOS TabGroupColor.nsColor (pastelTint:
    /// saturation * 0.45, brightness + (1 - brightness) * 0.45).
    /// </summary>
    public static Color ToColor(BrowserTabGroupColor color)
    {
        var baseColor = color switch
        {
            BrowserTabGroupColor.Gray => Color.FromArgb(142, 142, 147),
            BrowserTabGroupColor.Blue => Color.FromArgb(0, 122, 255),
            BrowserTabGroupColor.Red => Color.FromArgb(255, 59, 48),
            BrowserTabGroupColor.Yellow => Color.FromArgb(255, 204, 0),
            BrowserTabGroupColor.Green => Color.FromArgb(52, 199, 89),
            BrowserTabGroupColor.Pink => Color.FromArgb(255, 45, 85),
            BrowserTabGroupColor.Purple => Color.FromArgb(175, 82, 222),
            BrowserTabGroupColor.Cyan => Color.FromArgb(50, 173, 230),
            BrowserTabGroupColor.Orange => Color.FromArgb(255, 149, 0),
            _ => Color.FromArgb(142, 142, 147),
        };
        return PastelTint(baseColor);
    }

    public static Color ToTint(BrowserTabGroupColor color, int alpha)
    {
        var c = ToColor(color);
        return Color.FromArgb(Math.Clamp(alpha, 0, 255), c.R, c.G, c.B);
    }

    private static Color PastelTint(Color source)
    {
        RgbToHsb(source, out var hue, out var saturation, out var brightness);
        var s = saturation * 0.45;
        var b = brightness + (1.0 - brightness) * 0.45;
        return HsbToRgb(hue, s, b);
    }

    private static void RgbToHsb(Color c, out double h, out double s, out double b)
    {
        var r = c.R / 255.0;
        var g = c.G / 255.0;
        var bl = c.B / 255.0;
        var max = Math.Max(r, Math.Max(g, bl));
        var min = Math.Min(r, Math.Min(g, bl));
        var delta = max - min;
        b = max;
        s = max == 0 ? 0 : delta / max;
        if (delta == 0)
        {
            h = 0;
        }
        else if (max == r)
        {
            h = ((g - bl) / delta + (g < bl ? 6 : 0)) / 6.0;
        }
        else if (max == g)
        {
            h = ((bl - r) / delta + 2) / 6.0;
        }
        else
        {
            h = ((r - g) / delta + 4) / 6.0;
        }
    }

    private static Color HsbToRgb(double h, double s, double b)
    {
        var i = (int)Math.Floor(h * 6);
        var f = h * 6 - i;
        var p = b * (1 - s);
        var q = b * (1 - f * s);
        var t = b * (1 - (1 - f) * s);
        var (r, g, bl) = (i % 6) switch
        {
            0 => (b, t, p),
            1 => (q, b, p),
            2 => (p, b, t),
            3 => (p, q, b),
            4 => (t, p, b),
            _ => (b, p, q),
        };
        return Color.FromArgb(
            Math.Clamp((int)Math.Round(r * 255), 0, 255),
            Math.Clamp((int)Math.Round(g * 255), 0, 255),
            Math.Clamp((int)Math.Round(bl * 255), 0, 255));
    }
}

/// <summary>
/// Represents a group of tabs in the Windows browser tab strip.
/// </summary>
internal sealed class BrowserTabGroup
{
    public Guid Id { get; }
    public string Name { get; set; }
    public BrowserTabGroupColor Color { get; set; }
    public bool IsCollapsed { get; set; }

    public BrowserTabGroup(
        Guid? id = null,
        string name = "",
        BrowserTabGroupColor color = BrowserTabGroupColor.Blue,
        bool isCollapsed = false)
    {
        Id = id ?? Guid.NewGuid();
        Name = name;
        Color = color;
        IsCollapsed = isCollapsed;
    }

    public string DisplayName => Name.Length > 10 ? Name[..10] + "…" : Name;
}

internal sealed record BrowserTabGroupHeader(
    Guid Id,
    string Name,
    BrowserTabGroupColor Color,
    bool IsCollapsed);
