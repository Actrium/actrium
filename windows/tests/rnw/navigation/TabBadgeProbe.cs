extern alias host;
using host::Actrium.Windows;
using State = host::Actrium.Windows.BrowserTabSecurityState;

internal static partial class Program
{
    private static async Task VerifyTabBadgeAsync(Form form, BrowserTab tab)
    {
        await Task.Delay(350);
        VerifyActiveBadgeLayout(form, tab);
        VerifyInactiveBadgeRepaint();
        VerifySecurityOwnership();
        await VerifyBadgeExpiryAsync();
        await VerifyBadgeReconnectAsync();
        await VerifyInvalidReportRecoveryAsync();
        Console.WriteLine("[ok] Active tab capsule, address layout, hit testing and expiry");
    }

    private static void VerifyInactiveBadgeRepaint()
    {
        using var strip = new BrowserTabStrip { Size = new Size(1200, 100) };
        strip.CreateControl();
        var background = new BrowserTabHeader(Guid.NewGuid(), "Background", false, null, SecurityState: State.Trusted);
        var active = new BrowserTabHeader(Guid.NewGuid(), "Active", false, null);
        strip.UpdateTabs([background, active], active.Id);
        var invalidated = Rectangle.Empty;
        strip.Invalidated += (_, args) => invalidated = args.InvalidRect;
        foreach (var state in new[] { State.Danger, State.Unknown })
        {
            invalidated = Rectangle.Empty;
            strip.UpdateSecurityState(background.Id, state);
            if (!invalidated.Contains(0, strip.Height / 2) || invalidated.IntersectsWith(strip.ActiveBounds))
                throw new InvalidOperationException($"Expected only the background tab to be invalidated for {state}.");
        }
    }

    private static void VerifyActiveBadgeLayout(Form form, BrowserTab tab)
    {
        var toolbar = (BrowserToolbar)form.GetType().GetField("toolbar", PrivateInstance)!.GetValue(form)!;
        var strip = toolbar.TabStrip;
        var editor = (Control)typeof(BrowserToolbar).GetField("addressPanel", PrivateInstance)!.GetValue(toolbar)!;
        var box = strip.ActiveIconBounds;
        if (box.IsEmpty || tab.SecurityState != State.Unknown)
            throw new InvalidOperationException("The local test document must have an unknown badge.");
        void Mouse(string method, MouseButtons button, Point point) =>
            typeof(BrowserTabStrip).GetMethod(method, PrivateInstance)!.Invoke(strip,
                [new MouseEventArgs(button, 1, point.X, point.Y, 0)]);
        Mouse("OnMouseMove", MouseButtons.None, new Point(box.Left + 5, box.Top + 5));
        VerifyBadgeSpacing(strip, editor, tab.Id);
        strip.UpdateSecurityState(tab.Id, tab.SecurityState);
        var expanded = strip.ActiveIconBounds;
        if (expanded.Left != box.Left || editor.Left < expanded.Right)
            throw new InvalidOperationException("The address editor overlaps the security badge.");
        var hit = false;
        void Selected(object? sender, BrowserTabRequestedEventArgs e) => hit = e.IdentityClick;
        strip.TabSelected += Selected;
        try
        {
            var text = new Point(expanded.Right - 6, expanded.Top + expanded.Height / 2);
            Mouse("OnMouseDown", MouseButtons.Left, text);
            Mouse("OnMouseUp", MouseButtons.Left, text);
            if (!hit || tab.ActrContent is not null)
                throw new InvalidOperationException("The expanded text must be an icon click without opening Discovery for a web tab.");
        }
        finally { strip.TabSelected -= Selected; }
        tab.IsShowingErrorPage = true;
        form.GetType().GetMethod("SyncTabStrip", PrivateInstance)!.Invoke(form, null);
        try
        {
            var failed = strip.ActiveIconBounds;
            if (failed.Width <= expanded.Width || editor.Left < failed.Right)
                throw new InvalidOperationException("Unavailable must fit ahead of the address editor.");
            hit = false;
            strip.TabSelected += Selected;
            var point = new Point(failed.Right - 6, failed.Top + failed.Height / 2);
            Mouse("OnMouseDown", MouseButtons.Left, point);
            Mouse("OnMouseUp", MouseButtons.Left, point);
            if (hit) throw new InvalidOperationException("A failed page emitted an icon click.");
        }
        finally
        {
            strip.TabSelected -= Selected;
            tab.IsShowingErrorPage = false;
            form.GetType().GetMethod("SyncTabStrip", PrivateInstance)!.Invoke(form, null);
        }
    }

    private static void VerifyBadgeSpacing(BrowserTabStrip strip, Control editor, Guid id)
    {
        using var graphics = strip.CreateGraphics();
        using var font = new Font(strip.Font.FontFamily, 6.8f, FontStyle.Bold);
        var iconWidth = BrowserTheme.Metrics.Scale(16, strip.DeviceDpi);
        var gap = BrowserTheme.Metrics.Scale(4, strip.DeviceDpi);
        var hPad = BrowserTheme.Metrics.Scale(4, strip.DeviceDpi);
        (State State, string Label)[] labels =
        [
            (State.Trusted, "✓ Sealed"), (State.Fair, "* Accepted"), (State.Warning, "! Broken"),
            (State.Danger, "! Danger"), (State.Unavailable, "Unavailable"), (State.Unknown, "Unknown")
        ];
        foreach (var (state, label) in labels)
        {
            strip.UpdateSecurityState(id, state);
            var expanded = strip.ActiveIconBounds;
            var width = TextRenderer.MeasureText(graphics, label, font, Size.Empty,
                TextFormatFlags.SingleLine | TextFormatFlags.NoPadding).Width;
            var expectedWidth = iconWidth + gap + width + 2 * hPad;
            if (expanded.Width != expectedWidth)
                throw new InvalidOperationException($"{label} has width {expanded.Width}px, expected {expectedWidth}px.");
            if (editor.Left < expanded.Right)
                throw new InvalidOperationException($"The address editor covers {label}.");
        }
    }

    private static void VerifySecurityOwnership()
    {
        using var tab = new BrowserTab { Address = "https://first.example/", WebNavigationId = 42 };
        tab.WebVerdict = State.Trusted;
        if (tab.SecurityState != State.Trusted) throw new InvalidOperationException("Missing web verdict.");
        tab.WebNavigationId = 43;
        if (tab.SecurityState != State.Unknown) throw new InvalidOperationException("New document inherited HTTPS verdict.");
        tab.IsShowingStartPage = true;
        if (tab.SecurityState != State.Trusted) throw new InvalidOperationException("The start page should be Safe.");
        tab.IsShowingErrorPage = true;
        if (tab.SecurityState != State.Unavailable) throw new InvalidOperationException("Failure must override Safe.");
        tab.IsShowingErrorPage = false;
        if (tab.SecurityState != State.Trusted) throw new InvalidOperationException("Recovery retained the error badge.");
        tab.IsShowingStartPage = false;
        tab.WebVerdict = State.Trusted;
        tab.ActrContent = CreateSession(new TestPresentation());
        if (tab.SecurityState != State.Unknown) throw new InvalidOperationException("An unbound Guest inherited HTTPS trust.");
        tab.IsShowingErrorPage = true;
        if (tab.SecurityState != State.Unavailable) throw new InvalidOperationException("Failed Guest did not turn grey.");
        tab.IsShowingErrorPage = false;
        tab.FailInitialization("test", null);
        if (tab.SecurityState != State.Unavailable) throw new InvalidOperationException("Missing initialization error badge.");
    }

    private static async Task VerifyBadgeReconnectAsync()
    {
        Action? reconnect = null;
        var calls = 0;
        var release = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var published = new List<State>();
        ActrBadgeMonitor? monitor = null;
        using var owned = monitor = new ActrBadgeMonitor(async token =>
        {
            var round = Interlocked.Increment(ref calls);
            if (round == 2) await release.Task.WaitAsync(token);
            var status = round == 2 ? "UNCONTROLLED" : "CONTROLLED";
            var rows = new[] { "f", "s" }.Select(actrId =>
                new { actrId, status, stateDigestHex = "digest", validUntilMs = DateTimeOffset.UtcNow.AddMinutes(1).ToUnixTimeMilliseconds() });
            return (new("f", "s", "rpc"), new(System.Text.Json.JsonSerializer.Serialize(new { rows }), null));
        }, () => published.Add(monitor!.State), (refresh, _) =>
        {
            reconnect = refresh;
            return Task.FromResult<IDisposable?>(null);
        });
        monitor.Refresh();
        await WaitForAsync(() => monitor.State == State.Trusted, "Initial badge missing.");
        monitor.Refresh();
        await WaitForAsync(() => calls == 2, "Second query missing.");
        reconnect!();
        await WaitForAsync(() => monitor.State == State.Unknown, "A reconnect retained a verdict.");
        release.SetResult();
        await WaitForAsync(() => calls == 3 && monitor.State == State.Trusted, "Reconnect did not refresh.");
        if (published.Contains(State.Danger)) throw new InvalidOperationException("Stale verdict accepted.");
    }

    private static async Task VerifyInvalidReportRecoveryAsync()
    {
        var pair = new ActrDiscoveryConnection("f", "s", "rpc");
        var calls = 0;
        var changes = new List<State>();
        ActrBadgeMonitor? monitor = null;
        using var owned = monitor = new ActrBadgeMonitor(_ =>
        {
            var round = Interlocked.Increment(ref calls);
            var rows = new[] { "f", "s" }.Select(actrId =>
                new { actrId, status = "CONTROLLED", stateDigestHex = "digest", validUntilMs = DateTimeOffset.UtcNow.AddMinutes(1).ToUnixTimeMilliseconds() });
            var json = round == 2 ? "{" : System.Text.Json.JsonSerializer.Serialize(new { rows });
            return Task.FromResult((pair, new ActrDiscoveryAssurance(json, null)));
        }, () => changes.Add(monitor!.State));
        monitor.Refresh();
        await WaitForAsync(() => monitor.State == State.Trusted, "First review failed.");
        monitor.Refresh();
        await WaitForAsync(() => monitor.State == State.Unknown, "An invalid report left a stale green badge.");
        await WaitForAsync(() => monitor.State == State.Trusted, "A malformed report stopped future reviews.")
            .WaitAsync(TimeSpan.FromSeconds(15));
        if (!changes.SequenceEqual([State.Trusted, State.Unknown, State.Trusted]))
            throw new InvalidOperationException("Unexpected badge changes while recovering.");
        Console.WriteLine("[ok] Invalid badge report clears the verdict and the next scheduled review recovers");
    }

    private static async Task VerifyBadgeExpiryAsync()
    {
        var calls = 0;
        var pair = new ActrDiscoveryConnection("f", "s", "rpc");
        var published = new List<State>();
        ActrBadgeMonitor? monitor = null;
        using var owned = monitor = new ActrBadgeMonitor(async token =>
        {
            Interlocked.Increment(ref calls);
            await Task.Delay(30, token);
            var expiry = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() + 500;
            var rows = new[] { "f", "s" }.Select(actrId =>
                new { actrId, status = "CONTROLLED", stateDigestHex = "a", validUntilMs = expiry });
            return (pair, new ActrDiscoveryAssurance(System.Text.Json.JsonSerializer.Serialize(new { rows }), null));
        }, () => published.Add(monitor!.State));
        monitor.Refresh();
        monitor.Refresh();
        await WaitForAsync(() => published.Count == 2, "The signed badge did not expire.");
        if (calls != 1 || !published.SequenceEqual([State.Trusted, State.Unknown]))
            throw new InvalidOperationException("Overlapping queries or stale badge after expiry.");
        monitor.Refresh();
        monitor.Dispose();
        await Task.Delay(100);
        if (published.Count != 2)
            throw new InvalidOperationException("A disposed monitor published a late result.");
    }
}
