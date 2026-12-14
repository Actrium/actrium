namespace Actrium.Windows;

internal sealed partial class MainForm
{
    private async Task OpenActrDiscoveryAsync(BrowserTab tab)
    {
        tab.CancelRealmNavigation();
        using var navigation = new CancellationTokenSource();
        tab.RealmNavigation = navigation;
        tab.PendingRealmAddress = NavigationPolicy.ActrDiscoveryAddress;
        var ui = SynchronizationContext.Current
            ?? throw new InvalidOperationException("ACTR Discovery requires the browser UI thread.");
        var presentation = new ActrChildWindowPresentation();
        ActrTabSession? session = null;
        bool IsCurrent() => !IsDisposed && !Disposing && tabs.Contains(tab)
            && tab.RealmNavigation == navigation && !navigation.IsCancellationRequested;
        try
        {
            var discovery = new ActrDiscoverySession(tab.Id, ui,
                () => session is not null && (IsCurrent() || tab.ActrContent == session), DiscoverySources);
            session = new ActrTabSession(presentation, discovery);
            startingActrSessions.Add(session);
            presentation.Content.Dock = DockStyle.Fill;
            webViewHost.Controls.Add(presentation.Content);
            presentation.Content.SendToBack();
            var profile = isPrivateWindow ? userDataFolder : WindowsAppPaths.GetLocalAppDataRoot();
            SyncActiveTabUi(replaceAddressInput: true);
            SyncTabStrip();
            await session.StartAsync(tab.Id, ++tab.ActrGeneration, profile, navigation.Token);
            if (IsCurrent())
                CommitActrPresentation(tab, session, recordVisit: false);
        }
        catch (OperationCanceledException) when (navigation.IsCancellationRequested)
        {
            // The tab navigated away or closed.
        }
        catch (ActrOpenException error)
        {
            if (IsCurrent())
                ShowActrOpenFailure(tab, NavigationPolicy.ActrDiscoveryAddress, error.Code, error);
        }
        finally
        {
            if (session is not null)
            {
                startingActrSessions.Remove(session);
                if (tab.ActrContent != session)
                    session.Dispose();
            }
            else
            {
                presentation.Dispose();
            }
            if (tab.RealmNavigation == navigation)
            {
                tab.RealmNavigation = null;
                tab.PendingRealmAddress = null;
                SyncActiveTabUi(replaceAddressInput: true);
                SyncTabStrip();
            }
        }
    }

    private ActrDiscoverySourceTab[] DiscoverySources()
    {
        var windows = isPrivateWindow
            ? new[] { this }
            : Application.OpenForms.OfType<MainForm>()
                .Where(window => !window.isPrivateWindow
                    && string.Equals(window.userDataFolder, userDataFolder, StringComparison.OrdinalIgnoreCase));
        return windows.Where(window => !window.IsDisposed && !window.Disposing)
            .SelectMany(window => window.tabs)
            .Where(tab => tab.ActrContent?.DiscoverySource is not null)
            .Select(tab => new ActrDiscoverySourceTab(tab.Id, tab.DisplayTitle, tab.ActrContent!.DiscoverySource!))
            .ToArray();
    }
}
