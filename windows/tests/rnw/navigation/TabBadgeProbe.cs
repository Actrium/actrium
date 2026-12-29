extern alias host;
using host::Actrium.Windows;
using State = host::Actrium.Windows.BrowserTabSecurityState;

internal static partial class Program
{
    private static async Task VerifyTabBadgeAsync(Form form, BrowserTab tab)
    {
        await Task.Delay(350);
        VerifySystemPageBadge(form, tab);
        VerifyActiveBadgeLayout(form, tab);
        VerifyInactiveBadgeRepaint();
        VerifyBadgeRevealExpiry();
        VerifyBadgeRevealClip();
        VerifySecurityOwnership();
        await VerifyBadgeExpiryAsync();
        await VerifyBadgeReconnectAsync();
        await VerifyInvalidReportRecoveryAsync();
        Console.WriteLine("[ok] Active tab capsule, address layout, hit testing and expiry");
    }

    private static void VerifySystemPageBadge(Form form, BrowserTab tab)
    {
        var toolbar = (BrowserToolbar)form.GetType().GetField("toolbar", PrivateInstance)!.GetValue(form)!;
        var strip = toolbar.TabStrip;
        var sync = form.GetType().GetMethod("SyncTabStrip", PrivateInstance)!;
        var editor = (Control)typeof(BrowserToolbar).GetField("addressPanel", PrivateInstance)!.GetValue(toolbar)!;
        var original = strip.ActiveIconBounds;
        var originalLeft = editor.Left;
        var size = BrowserTheme.Metrics.Scale(16, strip.DeviceDpi);
        try
        {
            tab.IsShowingStartPage = true;
            sync.Invoke(form, null);
            if (strip.ActiveIconBounds.Width != size)
                throw new InvalidOperationException("The active Home tab must reserve only the icon width.");
            if (editor.Left != originalLeft - (original.Width - size))
                throw new InvalidOperationException("The Home address editor must reclaim the entire badge width.");
            var headers = (IReadOnlyList<BrowserTabHeader>)typeof(BrowserTabStrip)
                .GetField("tabs", PrivateInstance)!.GetValue(strip)!;
            var home = headers.Single(header => header.Id == tab.Id);
            var icon = new Rectangle(0, 0, size, size);
            using var image = new Bitmap(size * 4, size);
            using var graphics = Graphics.FromImage(image);
            var bounds = (Rectangle)typeof(BrowserTabStrip).GetMethod("DrawIdentity", PrivateInstance)!
                .Invoke(strip, [graphics, home, icon, false])!;
            if (bounds != icon)
                throw new InvalidOperationException("An inactive Home tab must not reserve capsule spacing.");

            tab.IsShowingStartPage = false;
            tab.LibraryContent = new BrowserLibrarySession(NavigationPolicy.BookmarksAddress,
                new BrowserLibrarySnapshot([], null), false, (_, _, _) => Task.FromResult<object?>(null));
            sync.Invoke(form, null);
            if (strip.ActiveIconBounds.Width != size)
                throw new InvalidOperationException("The bookmarks page must reserve only the icon width.");
        }
        finally
        {
            tab.LibraryContent?.Dispose();
            tab.LibraryContent = null;
            tab.IsShowingStartPage = false;
            sync.Invoke(form, null);
        }
        if (strip.ActiveIconBounds != original || original.Width != size || editor.Left != originalLeft)
            throw new InvalidOperationException("Returning to a web page must keep the badge hidden.");
    }

    private static void VerifyInactiveBadgeRepaint()
    {
        using var strip = new BrowserTabStrip { Size = new Size(1200, 100) };
        strip.CreateControl();
        var background = new BrowserTabHeader(Guid.NewGuid(), "Background", false, null, SecurityState: State.Trusted, ShowsAddressSecurity: true);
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

    private static void VerifyBadgeRevealExpiry()
    {
        using var strip = new BrowserTabStrip { Size = new Size(1200, 100) };
        strip.CreateControl();
        var active = new BrowserTabHeader(Guid.NewGuid(), "Active", false, null, ShowsAddressSecurity: true);
        var background = new BrowserTabHeader(Guid.NewGuid(), "Background", false, null, ShowsAddressSecurity: true);
        var web = new BrowserTabHeader(Guid.NewGuid(), "Web", false, null);
        strip.UpdateTabs([background, active, web], active.Id);
        strip.UpdateSecurityState(web.Id, State.Trusted);
        strip.UpdateSecurityState(active.Id, State.Trusted);
        strip.UpdateSecurityState(background.Id, State.Unavailable);
        strip.UpdateTabs([background with { SecurityState = State.Unavailable }], background.Id);

        var starts = (Dictionary<Guid, long>)typeof(BrowserTabStrip).GetField("badgeRevealStart", PrivateInstance)!.GetValue(strip)!;
        var timer = (System.Windows.Forms.Timer)typeof(BrowserTabStrip).GetField("animTimer", PrivateInstance)!.GetValue(strip)!;
        var step = typeof(BrowserTabStrip).GetMethod("StepAnimation", PrivateInstance)!;
        if (starts.ContainsKey(web.Id))
            throw new InvalidOperationException("Web verdicts must not start a badge reveal.");
        starts[background.Id] = long.MaxValue;
        step.Invoke(strip, null);
        if (!timer.Enabled)
            throw new InvalidOperationException("The timer stopped during a badge reveal.");

        foreach (var id in starts.Keys)
            starts[id] = Environment.TickCount64 - 1000;
        step.Invoke(strip, null);
        if (starts.Count != 0 || timer.Enabled)
            throw new InvalidOperationException("Closed and unpainted tabs kept the badge timer running.");
    }

    private static void VerifyBadgeRevealClip()
    {
        using var strip = new BrowserTabStrip();
        var tab = new BrowserTabHeader(Guid.NewGuid(), "Active", false, null, SecurityState: State.Unavailable, ShowsAddressSecurity: true);
        var starts = (Dictionary<Guid, long>)typeof(BrowserTabStrip).GetField("badgeRevealStart", PrivateInstance)!.GetValue(strip)!;
        using var bitmap = new Bitmap(160, 32);
        using var graphics = Graphics.FromImage(bitmap);
        graphics.Clear(Color.Magenta);
        // Clamp progress to zero so only the initial circle can be painted.
        starts[tab.Id] = long.MaxValue;
        typeof(BrowserTabStrip).GetMethod("DrawSecurityBadge", PrivateInstance)!.Invoke(strip,
            [graphics, new Rectangle(0, 0, 160, 32), tab, true]);
        if (bitmap.GetPixel(16, 16).ToArgb() == Color.Magenta.ToArgb())
            throw new InvalidOperationException("The initial badge circle was not painted.");
        for (var x = 32; x < bitmap.Width; x++)
            for (var y = 0; y < bitmap.Height; y++)
                if (bitmap.GetPixel(x, y).ToArgb() != Color.Magenta.ToArgb())
                    throw new InvalidOperationException("Badge text escaped the initial reveal circle.");
    }

    private static void VerifyActiveBadgeLayout(Form form, BrowserTab tab)
    {
        var toolbar = (BrowserToolbar)form.GetType().GetField("toolbar", PrivateInstance)!.GetValue(form)!;
        var strip = toolbar.TabStrip;
        var editor = (Control)typeof(BrowserToolbar).GetField("addressPanel", PrivateInstance)!.GetValue(toolbar)!;
        var box = strip.ActiveIconBounds;
        var sync = form.GetType().GetMethod("SyncTabStrip", PrivateInstance)!;
        var size = BrowserTheme.Metrics.Scale(16, strip.DeviceDpi);
        foreach (var state in new[] { State.Warning, State.Trusted })
        {
            strip.UpdateSecurityState(tab.Id, state);
            if (strip.ActiveIconBounds.Width != size)
                throw new InvalidOperationException("Web verdicts must not display an address badge.");
        }
        using var session = CreateSession(new TestPresentation());
        tab.ActrContent = session;
        try
        {
            sync.Invoke(form, null);
            VerifyBadgeSpacing(strip, editor, tab.Id);
            var expanded = strip.ActiveIconBounds;
            if (expanded.Left != box.Left || editor.Left < expanded.Right)
                throw new InvalidOperationException("The address editor overlaps the security badge.");
        }
        finally
        {
            tab.ActrContent = null;
            sync.Invoke(form, null);
        }
        if (!ClickBadge(strip, strip.ActiveIconBounds) || tab.ActrContent is not null)
            throw new InvalidOperationException("The web icon must remain clickable without opening Discovery.");
        VerifyFailedBadgeLayout(form, tab, strip, editor, session);
    }

    private static void VerifyFailedBadgeLayout(Form form, BrowserTab tab, BrowserTabStrip strip,
        Control editor, ActrTabSession session)
    {
        tab.IsShowingErrorPage = true;
        try
        {
            foreach (var error in new[] { null, ActrOpenFailure.DownloadFailed })
            {
                tab.ActrContent = error is null ? null : session;
                tab.ActrOpenError = error;
                form.GetType().GetMethod("SyncTabStrip", PrivateInstance)!.Invoke(form, null);
                var failed = strip.ActiveIconBounds;
                if (failed.Width != BrowserTheme.Metrics.Scale(16, strip.DeviceDpi) || editor.Left < failed.Right)
                    throw new InvalidOperationException("Failed web and ACTR tabs must reserve only the icon width.");
                if (ClickBadge(strip, failed))
                    throw new InvalidOperationException("A failed page emitted an icon click.");
            }
        }
        finally
        {
            tab.ActrContent = null;
            tab.ActrOpenError = null;
            tab.IsShowingErrorPage = false;
            form.GetType().GetMethod("SyncTabStrip", PrivateInstance)!.Invoke(form, null);
        }
    }

    private static bool ClickBadge(BrowserTabStrip strip, Rectangle bounds)
    {
        var hit = false;
        void Selected(object? sender, BrowserTabRequestedEventArgs e) => hit = e.IdentityClick;
        strip.TabSelected += Selected;
        try
        {
            var point = new Point(bounds.Right - 6, bounds.Top + bounds.Height / 2);
            foreach (var method in new[] { "OnMouseDown", "OnMouseUp" })
                typeof(BrowserTabStrip).GetMethod(method, PrivateInstance)!.Invoke(strip,
                    [new MouseEventArgs(MouseButtons.Left, 1, point.X, point.Y, 0)]);
            return hit;
        }
        finally { strip.TabSelected -= Selected; }
    }

    private static void VerifyBadgeSpacing(BrowserTabStrip strip, Control editor, Guid id)
    {
        using var graphics = strip.CreateGraphics();
        using var font = new Font(strip.Font.FontFamily, 6.8f, FontStyle.Bold);
        var iconWidth = BrowserTheme.Metrics.Scale(16, strip.DeviceDpi);
        var gap = BrowserTheme.Metrics.Scale(4, strip.DeviceDpi);
        var hPad = BrowserTheme.Metrics.Scale(4, strip.DeviceDpi);
        (State State, string? Label)[] labels =
        [
            (State.Trusted, "✓ Sealed"), (State.Fair, "* Accepted"), (State.Warning, "! Broken"),
            (State.Danger, "! Danger"), (State.Unavailable, "Unavailable"), (State.Unknown, null)
        ];
        foreach (var (state, label) in labels)
        {
            strip.UpdateSecurityState(id, state);
            var expanded = strip.ActiveIconBounds;
            var expectedWidth = label is null
                ? iconWidth
                : iconWidth + gap + TextRenderer.MeasureText(graphics, label, font, Size.Empty,
                    TextFormatFlags.SingleLine | TextFormatFlags.NoPadding).Width + 2 * hPad;
            if (expanded.Width != expectedWidth)
                throw new InvalidOperationException($"{label ?? "Unknown"} has width {expanded.Width}px, expected {expectedWidth}px.");
            if (editor.Left < expanded.Right)
                throw new InvalidOperationException($"The address editor covers {label ?? "Unknown"}.");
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
        using var session = CreateSession(new TestPresentation());
        tab.ActrContent = session;
        if (tab.SecurityState != State.Unknown) throw new InvalidOperationException("An unbound Guest inherited HTTPS trust.");
        tab.IsShowingErrorPage = true;
        if (tab.SecurityState != State.Unknown) throw new InvalidOperationException("Failed Guest must show Unknown.");
        tab.IsShowingErrorPage = false;
        tab.FailInitialization("test", null);
        if (tab.SecurityState != State.Unknown) throw new InvalidOperationException("Failed Guest initialization must show Unknown.");
        tab.ActrContent = null;
        if (tab.SecurityState != State.Unavailable) throw new InvalidOperationException("Web initialization must stay unavailable.");
        tab.InitialAddress = "actr://test/initial";
        if (tab.SecurityState != State.Unknown) throw new InvalidOperationException("Initial ACTR navigation must show Unknown.");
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
