using System.Drawing;
using System.Text.Json;

namespace Actrium.Windows;

internal enum BrowserTabSecurityState { Unknown, Trusted, Fair, Warning, Danger, Unavailable }

internal static class TabSecurity
{
    public static Color ColorFor(BrowserTabSecurityState state) => state switch
    {
        BrowserTabSecurityState.Unavailable => Color.FromArgb(0x8E, 0x8E, 0x93),
        BrowserTabSecurityState.Trusted => Color.FromArgb(0x17, 0xAD, 0x70),
        BrowserTabSecurityState.Fair => Color.FromArgb(0xAD, 0xF2, 0xB9),
        BrowserTabSecurityState.Danger => Color.FromArgb(0xFF, 0x83, 0x7A),
        BrowserTabSecurityState.Warning or BrowserTabSecurityState.Unknown => Color.FromArgb(0xFF, 0xD3, 0x6C),
        _ => throw new ArgumentOutOfRangeException(nameof(state))
    };

    public static (Color Text, Color Fill) BadgeColors(BrowserTabSecurityState state, BrowserTheme theme)
    {
        var green = Color.FromArgb(0x93, 0xD6, 0x29);
        var red = Color.FromArgb(0xD9, 0x2E, 0x2E);
        return state switch
        {
            BrowserTabSecurityState.Trusted => (Color.White, Color.FromArgb(0x09, 0x60, 0x3E)),
            BrowserTabSecurityState.Fair =>
                (theme.IsDark ? green : Color.FromArgb(0x38, 0x60, 0x09), Color.FromArgb(28, green)),
            BrowserTabSecurityState.Warning or BrowserTabSecurityState.Danger =>
                (theme.IsDark ? Color.FromArgb(0xFF, 0xA6, 0xA6) : Color.FromArgb(0xAD, 0x1C, 0x1C), Color.FromArgb(28, red)),
            BrowserTabSecurityState.Unknown =>
                (Color.FromArgb(0x40, 0x35, 0x23), ColorFor(state)),
            BrowserTabSecurityState.Unavailable =>
                (theme.BarForeground, Color.FromArgb(28, theme.BarForegroundMuted)),
            _ => throw new ArgumentOutOfRangeException(nameof(state))
        };
    }

    public static BrowserTabSecurityState Web(string address, BrowserTabSecurityState verdict)
    {
        if (!Uri.TryCreate(address, UriKind.Absolute, out var uri))
            return BrowserTabSecurityState.Unknown;
        return uri.Scheme switch
        {
            "https" => verdict,
            "http" => BrowserTabSecurityState.Warning,
            _ => BrowserTabSecurityState.Unknown
        };
    }

    public static BrowserTabSecurityState VisibleSecurity(string json)
    {
        using var document = JsonDocument.Parse(json);
        var visible = document.RootElement.GetProperty("visibleSecurityState");
        var state = visible.GetProperty("securityState").GetString();
        var issues = visible.GetProperty("securityStateIssueIds").EnumerateArray().Select(item => item.GetString()).ToArray();
        if (state is "secure" && issues.Length == 0)
            return BrowserTabSecurityState.Trusted;
        if (issues.Length > 0 && issues.All(issue => issue is "displayed-mixed-content" or "ran-mixed-content"))
            return BrowserTabSecurityState.Fair;
        return BrowserTabSecurityState.Unknown;
    }
}

internal readonly record struct ActrBadge
{
    private readonly record struct Endpoint(BrowserTabSecurityState State, long Until)
    {
        public BrowserTabSecurityState At(long now) => Until > now ? State : BrowserTabSecurityState.Unknown;
    }

    private readonly Endpoint front;
    private readonly Endpoint service;

    private ActrBadge(Endpoint front, Endpoint service) => (this.front, this.service) = (front, service);

    public static ActrBadge Parse(ActrDiscoveryConnection pair, string? json)
    {
        if (json is null) return default;
        using var document = JsonDocument.Parse(json);
        var rows = document.RootElement.GetProperty("rows");
        return new(Read(rows, pair.FrontId), Read(rows, pair.ServiceId));
    }

    private static Endpoint Read(JsonElement rows, string id)
    {
        foreach (var row in rows.EnumerateArray())
        {
            if (row.GetProperty("actrId").GetString() != id) continue;
            if (!row.TryGetProperty("stateDigestHex", out var digest) || string.IsNullOrEmpty(digest.GetString())
                || !row.TryGetProperty("validUntilMs", out var expiry) || expiry.ValueKind != JsonValueKind.Number)
                return default;
            var state = row.GetProperty("status").GetString() switch
            {
                "CONTROLLED" => BrowserTabSecurityState.Trusted,
                "PRECHECK_CONTROLLED" => BrowserTabSecurityState.Fair,
                "UNCONTROLLED" => BrowserTabSecurityState.Danger,
                _ => BrowserTabSecurityState.Unknown
            };
            return new(state, expiry.GetInt64());
        }
        return default;
    }

    public long NextExpiry(long now) =>
        Math.Min(front.Until > now ? front.Until : long.MaxValue, service.Until > now ? service.Until : long.MaxValue);

    public BrowserTabSecurityState At(long now) => (front.At(now), service.At(now)) switch
    {
        (BrowserTabSecurityState.Danger, _) or (_, BrowserTabSecurityState.Danger) => BrowserTabSecurityState.Danger,
        (BrowserTabSecurityState.Unknown, _) or (_, BrowserTabSecurityState.Unknown) => BrowserTabSecurityState.Unknown,
        (BrowserTabSecurityState.Trusted, BrowserTabSecurityState.Trusted) => BrowserTabSecurityState.Trusted,
        _ => BrowserTabSecurityState.Fair
    };
}
