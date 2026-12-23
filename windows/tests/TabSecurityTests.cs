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
        ActrBadge Read(string front, string service, string? proof = "a") =>
            ActrBadge.Parse(pair, JsonSerializer.Serialize(new
            {
                rows = new object[] {
                    new { actrId = "other", status = "UNCONTROLLED", stateDigestHex = "c", validUntilMs = 300 },
                    new { actrId = "service", status = service, stateDigestHex = "b", validUntilMs = 200 },
                    new { actrId = "front", status = front, stateDigestHex = proof, validUntilMs = 100 },
                }
            }));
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
        var rgb = new[] { State.Trusted, State.Fair, State.Unknown, State.Danger, State.Warning }
            .Select(state => TabSecurity.ColorFor(state).ToArgb() & 0xffffff);
        if (!rgb.SequenceEqual([0x17AD70, 0xADF2B9, 0xFFD36C, 0xFF837A, 0xFFD36C]))
            throw new InvalidOperationException("The tab colors must match the Discovery legend.");
        return Task.CompletedTask;
    }
}
