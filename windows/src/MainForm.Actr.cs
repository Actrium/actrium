using System.Text.Json;

namespace Actrium.Windows;

internal sealed partial class MainForm
{
    private readonly HashSet<ActrTabSession> startingActrSessions = [];

    private void ShowTabWebView(BrowserTab tab)
    {
        // Keep the WebView2 controller attached as tabs come in and out of view.
        if (tab.WebView.Parent != webViewHost)
            webViewHost.Controls.Add(tab.WebView);
        tab.WebView.Show();
        tab.WebView.BringToFront();
    }

    private void ShowWebContent(BrowserTab tab)
    {
        var transferFocus = (tab.RendererPresentation is not null || tab.IsShowingStartPage) && ContentHasFocus(tab);
        if (tab.RendererPresentation is not null)
        {
            CancelSnapshotCapture(tab);
            tab.Snapshot = null;
        }
        tab.CloseLibrary();
        CloseActrContent(tab);
        tab.IsShowingStartPage = false;
        if (activeTab == tab)
        {
            startPage.Hide();
            ShowTabWebView(tab);
            if (transferFocus)
                DirectFocus(BrowserFocusTarget.Content);
        }
    }

    private static void CloseActrContent(BrowserTab tab)
    {
        if (tab.ActrContent is not { } renderer)
            return;
        tab.ActrContent = null;
        renderer.SetActive(false);
        renderer.Dispose();
    }

    private async Task PresentActrAsync(BrowserTab tab, string address, VerifiedActrLaunch package,
        Func<bool> isCurrent, CancellationToken cancellation, bool recordVisit,
        Func<JsonElement, CancellationToken, ActrFileReferences, Task<object?>>? receive = null, Func<ValueTask>? close = null,
        Action<Func<string, object, Task>>? bindPublisher = null,
        (string PublisherIdentity, string ApplicationTemplateId)? realmStorage = null,
        Action? commitVerifiedFront = null, string? realmName = null, IActrDiscoverySource? discoverySource = null)
    {
        var presentation = new ActrChildWindowPresentation();
        ActrTabSession? session = null;
        var attached = false;
        try
        {
            cancellation.ThrowIfCancellationRequested();
            var root = WindowsAppPaths.GetLocalAppDataRoot();
            var profile = isPrivateWindow ? userDataFolder : root;
            var permissions = ActrWindowsHost.CreatePermissions(
                package, isPrivateWindow ? null : root, realmStorage?.PublisherIdentity, realmName);
            var storage = await Task.Run(() => ActrTabStorage.Prepare(
                root, isPrivateWindow ? userDataFolder : null, package, realmStorage), cancellation);
            if (!isCurrent())
                return;
            var windowsHost = new ActrWindowsHost(this, presentation.Content, package, profile,
                () => activeTab == tab && session is not null && tab.ActrContent == session, UpdateTitle, permissions);
            if (storage is not null)
            {
                storage.RegisterPreview = windowsHost.FileReferences.RegisterStored;
#if ACTRIUM_CORE_BINDINGS
                storage.EditReference = windowsHost.EditReferenceAsync;
                storage.Original = windowsHost.OriginalAsync;
#endif
            }
            session = new ActrTabSession(presentation, package, address,
                (request, token) => DispatchActrHostAsync(windowsHost, receive, request, token),
                async () =>
                {
                    try { windowsHost.Dispose(); }
                    finally { if (close is not null) await close(); }
                }, storage, windowsHost.Deactivate, discoverySource)
            {
                GuestPermissions = permissions,
            };
            permissions.DurableDecisionsChanged += decisions =>
            {
                foreach (var peer in FindPeerGuestPermissions(permissions))
                    peer.ApplyDurableDecisions(decisions);
            };
            startingActrSessions.Add(session);
            bindPublisher?.Invoke(session.PublishAsync);
            presentation.Content.Dock = DockStyle.Fill;
            webViewHost.Controls.Add(presentation.Content);
            presentation.Content.SendToBack();
            await session.StartAsync(tab.Id, ++tab.ActrGeneration, profile, cancellation);
            if (!isCurrent())
                return;
            commitVerifiedFront?.Invoke();

            attached = true;
            CommitActrPresentation(tab, session, recordVisit);

            void UpdateTitle(string title)
            {
                if (session is null || (!isCurrent() && tab.ActrContent != session))
                    throw new InvalidOperationException("The ACTR tab title session has ended.");
                session.SetTitle(title);
                if (tab.ActrContent != session)
                    return;
                tab.Title = session.Title;
                SyncActiveTabUi();
                SyncTabStrip();
            }
        }
        finally
        {
            if (session is not null)
            {
                startingActrSessions.Remove(session);
                if (!attached)
                    session.Dispose();
            }
            else
            {
                presentation.Dispose();
                package.Dispose();
                if (close is not null)
                    await close();
            }
        }
    }

    private void CommitActrPresentation(BrowserTab tab, ActrTabSession session, bool recordVisit)
    {
        var transferFocus = ContentHasFocus(tab) || (activeTab == tab && findBar.ContainsFocus);
        var previous = tab.ActrContent;
        tab.CloseLibrary();
        var wasLoading = tab.IsLoading;
        tab.ActrContent = session;
#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
        if (session.DiscoverySource is ActrTabService { CanAssessBadge: true } service)
        {
            tab.BadgeMonitor = new ActrBadgeMonitor(service.BadgeAsync, () => UpdateTabBadge(tab),
                service.WatchReconnectAsync, service);
            tab.BadgeMonitor.Refresh();
        }
#endif
        tab.IsShowingStartPage = false;
        tab.Address = session.Address;
        tab.Title = session.Title;
        tab.IsLoading = false;
        tab.IsShowingErrorPage = false;
        tab.ActrOpenError = null;
        tab.Snapshot = null;
        tab.Favicon = null;
        if (previous is null)
        {
            tab.WebNavigationId = null;
            tab.HasPendingGeneratedDocument = false;
            if (wasLoading)
                tab.WebView.CoreWebView2?.Stop();
            tab.WebView.Hide();
        }
        else
        {
            previous.SetActive(false);
            previous.Dispose();
        }
        if (activeTab == tab)
        {
            DismissFindBar();
            startPage.Hide();
            session.Presentation.Content.BringToFront();
            if (transferFocus)
                DirectFocus(BrowserFocusTarget.Content);
        }
        else
        {
            session.SetActive(false);
        }
        if (recordVisit)
            RecordHistoryVisit(tab);
        ScheduleSnapshotCapture(tab, 500);
        SyncActiveTabUi();
        SyncTabStrip();
        if (session.DiscoverySource is { } source)
            NotifyDiscoveryPickers(source.BindingId);
        if (session.RendererStopped is { } stopped)
            _ = WatchActrRendererAsync(tab, session, stopped);
    }

    private static Task<object?> DispatchActrHostAsync(ActrWindowsHost windowsHost,
        Func<JsonElement, CancellationToken, ActrFileReferences, Task<object?>>? receive,
        JsonElement request, CancellationToken cancellation)
    {
        var method = request.GetProperty("method").GetString();
        if (windowsHost.Handles(method))
            return windowsHost.ReceiveAsync(method!, request.GetProperty("payload"), cancellation);
        return receive?.Invoke(request, cancellation, windowsHost.FileReferences)
            ?? Task.FromException<object?>(new InvalidOperationException("The ACTR tab has no Service session."));
    }

    private void ResetGuestPermissions()
    {
        var current = activeTab?.ActrContent;
        if (current?.GuestPermissions is not { CanPersist: true } permissions)
            return;
        var confirm = MessageBox.Show(this, BrowserStrings.Format("dialog.actr.resetGuestPermissions", current.Title),
            BrowserStrings.Get("dialog.actr.resetGuestPermissionsTitle"),
            MessageBoxButtons.YesNo, MessageBoxIcon.Question, MessageBoxDefaultButton.Button2);
        if (confirm != DialogResult.Yes || activeTab?.ActrContent != current)
            return;

        try { permissions.Reset(); }
        catch (IOException error)
        {
            ShowTransientStatus(error.Message);
            return;
        }

        foreach (var peer in FindPeerGuestPermissions(permissions))
            peer.ClearDecisions();
        ShowTransientStatus(BrowserStrings.Get("status.actr.guestPermissionsReset"));
    }

    private static IEnumerable<ActrGuestPermissions> FindPeerGuestPermissions(ActrGuestPermissions source) =>
        Application.OpenForms.OfType<MainForm>()
            .SelectMany(window => window.tabs.Select(tab => tab.ActrContent).Concat(window.startingActrSessions))
            .OfType<ActrTabSession>()
            .Select(session => session.GuestPermissions)
            .OfType<ActrGuestPermissions>()
            .Where(peer => peer != source && peer.CanPersist && peer.Subject == source.Subject)
            .Distinct();

    private async Task WatchActrRendererAsync(BrowserTab tab, ActrTabSession session, Task<ActrRendererFailure> stopped)
    {
        var opening = tab.RealmNavigation;
        var failure = await stopped;
        // The outgoing view stays visible while its replacement starts. Only the
        // new navigation may commit a page or publish an error during that time.
        var superseded = false;
        while (tab.ActrContent == session && tab.PendingNavigation is { } pending)
        {
            superseded |= tab.RealmNavigation != opening;
            await pending;
        }
        if (IsDisposed || Disposing || !tabs.Contains(tab) || tab.ActrContent != session)
            return;
        ShowWebContent(tab);
        ShowActrOpenFailure(tab, session.Address, failure.Code, rendererReason: failure.Reason);
        if (!superseded && session.Package is { } package && failure.RetryRenderer && !tab.RetriedActrRenderer
            && ActrAddressInput.TryGetRestoreAddress(session.Address, out var address))
        {
            tab.RetriedActrRenderer = true;
            if (activeTab == tab)
                ShowTransientStatus(BrowserStrings.Get("status.actr.restartingRenderer"));
            if (TryGetActrFile(address, out _))
                await VerifyLocalActrPackageAsync(package.ArchivePath, tab, address,
                    package.Digest, recordVisit: false);
            else
                await DiscoverRealmAsync(tab, address, recordVisit: false);
        }
    }
}
