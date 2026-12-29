using System.Drawing;
using System.Text.Json;
using Actrium.Windows;
using State = Actrium.Windows.BrowserTabSecurityState;

internal static class TabSecurityTests
{
    private static void Expect(State expected, State actual)
    {
        if (expected != actual) throw new InvalidOperationException($"Expected {expected}, got {actual}");
    }

    public static Task Endpoints()
    {
        var pair = new ActrDiscoveryConnection("front", "service", "rpc");
        ActrBadge Read(string front, string service, string? proof = "a", string[]? ids = null, bool complete = true, bool serviceActive = true) =>
            ActrBadge.Parse(pair, JsonSerializer.Serialize(new
            {
                rows = new object[] {
                    new { actrId = "other", status = "UNCONTROLLED", stateDigestHex = "c", validUntilMs = 300 },
                    new { actrId = "service", status = service, stateDigestHex = "b", validUntilMs = 200 },
                    new { actrId = "front", status = front, stateDigestHex = proof, validUntilMs = 100 },
                }
            }), ids, complete, serviceActive);
        Expect(State.Fair, Read("PRECHECK_CONTROLLED", "UNCONTROLLED", serviceActive: false).At(0));
        Expect(State.Danger, Read("CONTROLLED", "CONTROLLED", ids: ["other"], serviceActive: false).At(0));
        Expect(State.Danger, Read("UNKNOWN", "CONTROLLED", ids: ["other"]).At(0));
        Expect(State.Unknown, Read("CONTROLLED", "CONTROLLED", ids: ["missing"]).At(0));
        Expect(State.Unknown, Read("CONTROLLED", "CONTROLLED", complete: false).At(0));
        Expect(State.Unknown, Read("CONTROLLED", "CONTROLLED", ids: ["other"]).At(300));
        string[][] edges = [["front", "service"], ["service", "search"], ["search", "service"], ["idle", "other"]];
        if (!ActrBadge.Reachable("front@1", edges).SetEquals(["front", "service", "search"]) ||
            ActrBadge.Reachable("front@1", edges[..1]).Contains("search"))
            throw new InvalidOperationException("Badge scope must follow active edges from the Front.");
        Expect(State.Trusted, Read("CONTROLLED", "CONTROLLED").At(99));
        Expect(State.Fair, Read("PRECHECK_CONTROLLED", "CONTROLLED").At(99));
        Expect(State.Unknown, Read("CONTROLLED", "UNKNOWN").At(0));
        Expect(State.Unknown, Read("CONTROLLED", "CONTROLLED", null).At(0));
        Expect(State.Unknown, Read("CONTROLLED", "unsupported").At(0));
        Expect(State.Danger, Read("UNCONTROLLED", "UNKNOWN").At(0));
        Expect(State.Unknown, Read("UNCONTROLLED", "CONTROLLED").At(100));
        Expect(State.Danger, Read("CONTROLLED", "UNCONTROLLED").At(100));
        Expect(State.Unknown, Read("CONTROLLED", "UNCONTROLLED").At(200));
        Expect(State.Unknown, ActrBadge.Parse(pair, null).At(0));
        return Task.CompletedTask;
    }

    public static Task BadgeContrast()
    {
        foreach (var theme in new[] { BrowserTheme.Light, BrowserTheme.Dark })
        foreach (var state in Enum.GetValues<State>())
        {
            var (text, fill) = TabSecurity.BadgeColors(state, theme);
            if (state == State.Unknown)
            {
                if (text.A != 0 || fill.A != 0 || TabSecurity.ColorFor(state).A != 0)
                    throw new InvalidOperationException("An unresolved verdict must not show a badge.");
                continue;
            }
            if (state == State.Unavailable && fill.ToArgb() == TabSecurity.ColorFor(State.Unknown).ToArgb())
                throw new InvalidOperationException("An unavailable web page must keep its neutral badge.");
            foreach (var surface in new[] { theme.TabActiveBackground, theme.SidebarBackground, theme.ControlHover })
            {
                int Blend(int fg, int bg) => (fg * fill.A + bg * (255 - fill.A) + 127) / 255;
                var background = Color.FromArgb(Blend(fill.R, surface.R), Blend(fill.G, surface.G), Blend(fill.B, surface.B));
                var a = Luminance(text) + 0.05;
                var b = Luminance(background) + 0.05;
                var ratio = Math.Max(a, b) / Math.Min(a, b);
                if (ratio < 4.5)
                    throw new InvalidOperationException($"{theme.Name} {state} badge contrast is only {ratio:F2} on {surface}.");
            }
        }
        return Task.CompletedTask;
    }

    private static double Luminance(Color color)
    {
        static double Linear(double c) => c <= 0.04045 ? c / 12.92 : Math.Pow((c + 0.055) / 1.055, 2.4);
        return 0.2126 * Linear(color.R / 255d) + 0.7152 * Linear(color.G / 255d) + 0.0722 * Linear(color.B / 255d);
    }

    public static Task Web()
    {
        Expect(State.Unknown, TabSecurity.Web("actr://app", State.Trusted));
        Expect(State.Unknown, TabSecurity.Web("about:blank", State.Trusted));
        Expect(State.Unknown, TabSecurity.Web("file:///package", State.Trusted));
        Expect(State.Warning, TabSecurity.Web("http://example.com", State.Trusted));
        Expect(State.Unknown, TabSecurity.Web("https://example.com", State.Unknown));
        Expect(State.Trusted, TabSecurity.Web("https://example.com", State.Trusted));
        Expect(State.Trusted, TabSecurity.VisibleSecurity("""{"visibleSecurityState":{"securityState":"secure","securityStateIssueIds":[]}}"""));
        Expect(State.Fair, TabSecurity.VisibleSecurity("""{"visibleSecurityState":{"securityState":"neutral","securityStateIssueIds":["displayed-mixed-content"]}}"""));
        Expect(State.Unknown, TabSecurity.VisibleSecurity("""{"visibleSecurityState":{"securityState":"insecure","securityStateIssueIds":["certificate-error"]}}"""));
        if ((TabSecurity.ColorFor(State.Unavailable).ToArgb() & 0xffffff) != 0x8E8E93)
            throw new InvalidOperationException("An unavailable page must have a grey address badge.");
        var rgb = new[] { State.Trusted, State.Fair, State.Danger, State.Warning }
            .Select(state => TabSecurity.ColorFor(state).ToArgb() & 0xffffff);
        if (!rgb.SequenceEqual([0x17AD70, 0xADF2B9, 0xFF837A, 0xFFD36C]))
            throw new InvalidOperationException("The tab colors must match the Discovery legend.");
        return Task.CompletedTask;
    }
}
