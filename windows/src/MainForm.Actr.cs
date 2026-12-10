using System.Text.Json;

namespace Actrium.Windows;

internal sealed partial class MainForm
{
    private readonly HashSet<ActrTabSession> startingActrSessions = [];

    private void FocusActiveContent()
    {
        if (activeTab?.ActrContent is { } renderer)
            renderer.Presentation.RequestFocus();
        else if (activeTab?.IsShowingStartPage == true)
            startPage.Focus();
        else
            activeTab?.WebView.Focus();
    }

    private void ShowTabWebView(BrowserTab tab)
    {
        // Keep the WebView2 controller attached as tabs come in and out of view.
        if (tab.WebView.Parent != webViewHost)
            webViewHost.Controls.Add(tab.WebView);
        tab.WebView.BringToFront();
        tab.WebView.Show();
    }

    private void ShowWebContent(BrowserTab tab)
    {
        CloseActrContent(tab);
        tab.IsShowingStartPage = false;
        if (activeTab == tab)
        {
            startPage.Hide();
            ShowTabWebView(tab);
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
        Action? commitVerifiedFront = null, string? realmName = null)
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
            var (initialPermissions, storage) = await Task.Run(() =>
            {
                var initial = permissions.ReadSnapshot();
                return (initial, ActrTabStorage.Prepare(
                    root, isPrivateWindow ? userDataFolder : null, package, realmStorage));
            }, cancellation);
            if (!isCurrent())
                return;
            var windowsHost = new ActrWindowsHost(this, presentation.Content, package, profile,
                () => activeTab == tab && session is not null && tab.ActrContent == session, UpdateTitle, permissions);
            session = new ActrTabSession(presentation, package, address,
                (request, token) => DispatchActrHostAsync(windowsHost, receive, request, token),
                async () =>
                {
                    try { windowsHost.Dispose(); }
                    finally { if (close is not null) await close(); }
                }, storage, windowsHost.Deactivate)
            {
                InitialPermissions = initialPermissions,
                GuestPermissions = permissions,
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

            var previous = tab.ActrContent;
            var wasLoading = tab.IsLoading;
            tab.ActrContent = session;
            tab.IsShowingStartPage = false;
            tab.Address = address;
            tab.Title = session.Title;
            tab.IsLoading = false;
            tab.IsShowingErrorPage = false;
            tab.ActrOpenError = null;
            tab.Snapshot = null;
            tab.Favicon = null;
            attached = true;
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
                startPage.Hide();
                presentation.Content.BringToFront();
            }
            else
            {
                session.SetActive(false);
            }
            if (recordVisit)
                RecordHistoryVisit(tab);
            SyncActiveTabUi();
            SyncTabStrip();
            if (session.RendererStopped is { } stopped)
                _ = WatchActrRendererAsync(tab, session, stopped);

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

    private async Task ResetGuestPermissionsAsync()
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

        var sessions = Application.OpenForms.OfType<MainForm>().SelectMany(window => window.tabs)
            .Select(tab => tab.ActrContent).OfType<ActrTabSession>()
            .Where(session => session.GuestPermissions is { CanPersist: true } state && state.Subject == permissions.Subject);
        try
        {
            await Task.WhenAll(sessions.Select(session =>
                session.PublishAsync("guestPermissions", session.GuestPermissions!.ClearDecisions())));
            ShowTransientStatus(BrowserStrings.Get("status.actr.guestPermissionsReset"));
        }
        catch (Exception error) when (error is IOException or OperationCanceledException or ObjectDisposedException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.actr.guestPermissionsResetReload"));
        }
    }

    private async Task WatchActrRendererAsync(BrowserTab tab, ActrTabSession session, Task<ActrRendererFailure> stopped)
    {
        var failure = await stopped;
        if (IsDisposed || Disposing || tab.ActrContent != session)
            return;
        ShowWebContent(tab);
        ShowActrOpenFailure(tab, session.Address, failure.Code);
        if (failure.RetryRenderer && !tab.RetriedActrRenderer && ActrAddressInput.TryGetRestoreAddress(session.Address, out var address))
        {
            tab.RetriedActrRenderer = true;
            if (activeTab == tab)
                ShowTransientStatus(BrowserStrings.Get("status.actr.restartingRenderer"));
            if (TryGetActrFile(address, out _))
                await VerifyLocalActrPackageAsync(session.Package.ArchivePath, tab, address,
                    session.Package.Digest, recordVisit: false);
            else
                await DiscoverRealmAsync(tab, address, recordVisit: false);
        }
    }
}
