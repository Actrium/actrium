using System.Text.Json;

namespace Actrium.Windows;

internal sealed partial class MainForm
{
    private void ShowWebContent(BrowserTab tab)
    {
        if (tab.ActrContent is not { } renderer)
            return;
        tab.ActrContent = null;
        renderer.Presentation.SetActive(false);
        renderer.Dispose();
        if (activeTab == tab)
        {
            webViewHost.Controls.Add(tab.WebView);
            tab.WebView.BringToFront();
        }
    }

    private async Task PresentActrAsync(BrowserTab tab, string address, VerifiedActrLaunch package,
        Func<bool> isCurrent, CancellationToken cancellation,
        Func<JsonElement, CancellationToken, Task<object?>>? receive = null, Func<ValueTask>? close = null,
        Action<Func<string, object, Task>>? bindPublisher = null, string? publisherIdentity = null)
    {
        var presentation = new ActrChildWindowPresentation();
        ActrTabSession? session = null;
        var attached = false;
        try
        {
            cancellation.ThrowIfCancellationRequested();
            var root = WindowsAppPaths.GetLocalAppDataRoot();
            var profile = isPrivateWindow ? userDataFolder : root;
            var storage = await Task.Run(() => ActrTabStorage.Prepare(
                root, isPrivateWindow ? userDataFolder : null, package, publisherIdentity), cancellation);
            if (!isCurrent())
                return;
            session = new ActrTabSession(presentation, package, address, receive, close, storage);
            bindPublisher?.Invoke(session.PublishAsync);
            presentation.Content.Dock = DockStyle.Fill;
            webViewHost.Controls.Add(presentation.Content);
            presentation.Content.SendToBack();
            await session.StartAsync(tab.Id, ++tab.ActrGeneration, profile, cancellation);
            if (!isCurrent())
                return;

            var previous = tab.ActrContent;
            tab.ActrContent = session;
            tab.Address = address;
            tab.Title = session.Title;
            tab.IsLoading = false;
            tab.IsShowingErrorPage = false;
            tab.Snapshot = null;
            tab.Favicon = null;
            attached = true;
            if (previous is null)
                webViewHost.Controls.Remove(tab.WebView);
            else
            {
                previous.Presentation.SetActive(false);
                previous.Dispose();
            }
            if (activeTab == tab)
            {
                presentation.Content.BringToFront();
                toolbar.SetAddress(tab.Address, replaceInput: true);
            }
            else
            {
                presentation.SetActive(false);
            }
            SyncActiveTabUi();
            SyncSidebar();
            if (session.RendererStopped is { } stopped)
                _ = WatchActrRendererAsync(tab, session, stopped);
        }
        finally
        {
            if (!attached && session is not null)
                session.Dispose();
            else if (session is null)
            {
                presentation.Dispose();
                package.Dispose();
                if (close is not null)
                    await close();
            }
        }
    }

    private async Task WatchActrRendererAsync(BrowserTab tab, ActrTabSession session, Task<string> stopped)
    {
        var reason = await stopped;
        if (IsDisposed || Disposing || tab.ActrContent != session)
            return;
        ShowWebContent(tab);
        ShowNavigationError(tab, reason);
        if (!tab.RetriedActrRenderer && ActrAddressInput.TryGetRestoreAddress(session.Address, out var address))
        {
            tab.RetriedActrRenderer = true;
            if (activeTab == tab)
                ShowTransientStatus(BrowserStrings.Get("status.actr.restartingRenderer"));
            if (TryGetActrFile(address, out _))
                await VerifyLocalActrPackageAsync(session.Package.ArchivePath, tab, address, session.Package.Digest);
            else
                await DiscoverRealmAsync(tab, address);
        }
    }
}
