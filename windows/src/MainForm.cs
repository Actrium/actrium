using System.ComponentModel;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Windows.Forms;
using Microsoft.Data.Sqlite;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

namespace Actrium.Windows;

internal sealed partial class MainForm : Form
{
    private readonly WindowsStartupOptions startupOptions;
    private readonly BrowserSessionStore sessionStore;
    private readonly BrowserHistoryStore historyStore;
    private readonly BrowserBookmarkStore bookmarkStore;
    private readonly BrowserSearchSettingsStore searchSettingsStore;
    private readonly BrowserStartupSettingsStore startupSettingsStore;
    private readonly BrowserWindowStateStore windowStateStore;
    private readonly string userDataFolder;
    private readonly bool shouldRestoreSession;
    private readonly bool shouldPersistSession;
    private readonly bool shouldRestoreWindowState;
    private readonly bool shouldPersistWindowState;
    private readonly bool isPrivateWindow;
    private readonly BrowserAppMenu appMenu;
    private readonly Panel contentHost;
    private readonly BrowserToolbar toolbar;
    private readonly BrowserFindBar findBar;
    private readonly BrowserDownloadManager downloadManager;
    private readonly BrowserPermissionManager permissionManager;
    private readonly BrowserScriptDialogManager scriptDialogManager;
    private readonly BrowserExternalProtocolManager externalProtocolManager;
    private readonly BrowserContentBlockingStore contentBlockingStore;
    private readonly BrowserStorageSyncCredentialStore browserSyncCredentialStore;
    private readonly BrowserSyncProviderSettingsStore browserSyncProviderSettingsStore;
    private readonly BrowserStorageSyncCoordinator browserSyncCoordinator;
    private readonly BrowserStorageSyncScheduler browserSyncScheduler;
    private readonly Panel webViewHost;
    private readonly BrowserStartPage startPage;
    private readonly BrowserTabOverviewPanel overviewPanel;
    private readonly BrowserStatusOverlay statusOverlay;
    private readonly List<BrowserTab> tabs = [];
    private readonly List<BrowserTabGroup> tabGroups = [];
    private readonly BrowserClosedTabStack closedTabs = new();
    private CoreWebView2Environment? webViewEnvironment;
    private TaskCompletionSource? privateBrowserExited;
    private BrowserTab? activeTab;
    private BrowserBookmarkSnapshot bookmarkSnapshot = BrowserBookmarkSnapshot.Empty();
    private BrowserSearchSettingsSnapshot searchSettingsSnapshot = BrowserSearchSettingsSnapshot.Default();
    private BrowserStartupSettingsSnapshot startupSettingsSnapshot = BrowserStartupSettingsSnapshot.Default();
    private FormBorderStyle windowedFormBorderStyle;
    private FormWindowState windowedWindowState;
    private bool windowedTopMost;
    private bool windowedToolbarVisible;
    private bool windowedFindBarVisible;
    private bool isFullScreen;
    private bool isBrowserFullScreen;
    private bool isPageFullScreen;
    private bool startupFailed;
    private bool contentBlockingEnabled;
    private string lastFindQuery = string.Empty;
    private string? lastCompletedDownloadPath;
    private readonly Dictionary<Guid, CancellationTokenSource> snapshotCaptureSchedules = [];
    private readonly HashSet<IActrTabPresentation> pendingSnapshots = [];
    private readonly SemaphoreSlim snapshotReader = new(1, 1);
    private CancellationTokenSource? startPageSnapshotSchedule;
    private CancellationTokenSource? resizeSnapshotSchedule;
    /// <summary>
    /// The single window-owned Start Page image every start-page card
    /// borrows, mirroring macOS's one shared native snapshot. Replaced as a
    /// whole on each capture and disposed with the window; never handed to a
    /// <see cref="BrowserTab.Snapshot"/> slot, whose ownership is per tab.
    /// </summary>
    private Bitmap? startPageSnapshot;

    public MainForm(WindowsStartupOptions startupOptions)
        : this(
            startupOptions,
            BrowserSessionStore.CreateDefault(),
            BrowserWindowStateStore.CreateDefault())
    {
    }

    internal MainForm(WindowsStartupOptions startupOptions, BrowserSessionStore sessionStore)
        : this(startupOptions, sessionStore, BrowserWindowStateStore.CreateDefault())
    {
    }

    internal MainForm(
        WindowsStartupOptions startupOptions,
        BrowserSessionStore sessionStore,
        BrowserWindowStateStore windowStateStore)
        : this(
            startupOptions,
            sessionStore,
            windowStateStore,
            BrowserProfilePolicy.GetDefaultUserDataFolder(),
            restoreSession: true,
            persistSession: true,
            restoreWindowState: true,
            persistWindowState: true,
            isPrivateWindow: false)
    {
    }

    internal MainForm(
        WindowsStartupOptions startupOptions,
        BrowserSessionStore sessionStore,
        BrowserWindowStateStore windowStateStore,
        string userDataFolder,
        bool restoreSession,
        bool persistSession,
        bool restoreWindowState,
        bool persistWindowState,
        bool isPrivateWindow)
    {
        this.startupOptions = startupOptions;
        this.sessionStore = sessionStore;
        historyStore = BrowserHistoryStore.CreateDefault();
        bookmarkStore = BrowserBookmarkStore.CreateDefault();
        bookmarkSnapshot = bookmarkStore.Load();
        searchSettingsStore = BrowserSearchSettingsStore.CreateDefault();
        searchSettingsSnapshot = searchSettingsStore.Load();
        startupSettingsStore = BrowserStartupSettingsStore.CreateDefault();
        startupSettingsSnapshot = startupSettingsStore.Load();
        this.windowStateStore = windowStateStore;
        this.userDataFolder = userDataFolder;
        shouldRestoreSession = restoreSession;
        shouldPersistSession = persistSession;
        shouldRestoreWindowState = restoreWindowState;
        shouldPersistWindowState = persistWindowState;
        this.isPrivateWindow = isPrivateWindow;
        contentBlockingStore = BrowserContentBlockingStore.CreateDefault();
        contentBlockingEnabled = contentBlockingStore.Load().IsEnabled;
        browserSyncCredentialStore = BrowserStorageSyncCredentialStore.CreateDefault();
        // Provider settings sit alongside the endpoint credential store: a
        // configured cloud provider connection routes browser sync through
        // the provider branch; the endpoint credentials stay the
        // development-only reference path.
        browserSyncProviderSettingsStore =
            BrowserSyncProviderSettingsStore.CreateDefault();
        // The coordinator stays reachable next to its scheduler: the sync
        // settings dialog reads the last provider round's diagnostics
        // summary from it for the collapsible diagnostics detail.
        browserSyncCoordinator = BrowserStorageSyncCoordinator.CreateDefault(
            browserSyncCredentialStore,
            browserSyncProviderSettingsStore);
        browserSyncScheduler = new BrowserStorageSyncScheduler(browserSyncCoordinator);
        Text = GetProductWindowTitle();
        Width = 1280;
        Height = 800;
        MinimumSize = new Size(BrowserWindowStateStore.MinimumWidth, BrowserWindowStateStore.MinimumHeight);

        appMenu = new BrowserAppMenu();
        toolbar = new BrowserToolbar();
        findBar = new BrowserFindBar();
        downloadManager = new BrowserDownloadManager(this, ShowTransientStatus, SetLastCompletedDownload);
        permissionManager = new BrowserPermissionManager(this, ShowTransientStatus);
        scriptDialogManager = new BrowserScriptDialogManager(this);
        externalProtocolManager = new BrowserExternalProtocolManager(this, ShowTransientStatus);
        webViewHost = new Panel
        {
            Dock = DockStyle.Fill,
        };
        startPage = new BrowserStartPage();
        startPage.Navigate += OpenStartPageAddress;
        startPage.OpenInNewTab += address => _ = CreateTabAsync(address);
        startPage.OpenInNewWindow += address => RequestNewWindow(address);
        startPage.OpenInNewTabGroup += address => _ = OpenStartPageAddressInNewTabGroupAsync(address);
        startPage.OpenInTabGroup += (address, groupId) => _ = OpenStartPageAddressInTabGroupAsync(address, groupId);
        startPage.DeleteItem += DeleteStartPageItem;
        startPage.GetTabGroups = () => tabGroups
            .Select(g => new BrowserTabGroupHeader(g.Id, g.Name, g.Color, g.IsCollapsed))
            .ToList();
        webViewHost.Controls.Add(startPage);
        contentHost = new Panel { Dock = DockStyle.Fill };
        contentHost.Controls.Add(webViewHost);
        // Tab overview surface (macOS Overview canvas): a card grid that
        // overlays the content host as a sibling of the docked webViewHost.
        // ShowTabOverview raises it above the WebView2 child HWND — both
        // are HWND-backed, so WinForms child z-order applies.
        overviewPanel = new BrowserTabOverviewPanel();
        contentHost.Controls.Add(overviewPanel);
        // Bottom-left status bubble above the content host (Chrome
        // behavior); it replaced the fixed toolbar status column. A sibling
        // of the docked webViewHost, kept on top by z-order.
        statusOverlay = new BrowserStatusOverlay();
        contentHost.Controls.Add(statusOverlay);
        statusOverlay.BringToFront();
        contentHost.Resize += (_, _) => ApplyPageRegions();
        webViewHost.Resize += (_, _) => ApplyPageRegions();
        webViewHost.ControlAdded += (_, args) =>
        {
            if (args.Control is { } added)
                added.Resize += OnPageContentResize;
            ApplyPageRegions();
        };
        webViewHost.ControlRemoved += (_, args) =>
        {
            if (args.Control is { } removed)
                removed.Resize -= OnPageContentResize;
        };
        foreach (Control child in webViewHost.Controls)
        {
            child.Resize += OnPageContentResize;
        }
        overviewPanel.Resize += (_, _) => ApplyRoundedRegion(overviewPanel);

        Controls.Add(contentHost);
        Controls.Add(findBar);
        Controls.Add(toolbar);
        // Compact app menu: every menu click funnels into the single
        // command router shared with keyboard shortcut handling.
        appMenu.CommandRequested += (_, args) => ExecuteCommand(args.Command, args.Argument);
        appMenu.SetSearchEngine(searchSettingsSnapshot.SearchEngineId);
        appMenu.SetRestorePreviousSession(startupSettingsSnapshot.RestorePreviousSession);
        appMenu.SetContentBlockingEnabled(contentBlockingEnabled);
        WireTabStrip();
        Activated += (_, _) =>
        {
            foreach (var tab in tabs) tab.BadgeMonitor?.Refresh();
        };
        WireOverview();
        WireToolbar();
        WireFindBar();

        // Theme lifecycle: subscribe per form and unsubscribe on FormClosed so
        // closed windows are not kept alive by the singleton manager across
        // the multi-window application lifetime. A DPI change re-runs the
        // cascade because every ApplyTheme re-measures from DeviceDpi.
        BrowserThemeManager.Instance.Changed += OnSystemThemeChanged;
        FormClosed += OnFormClosedUnsubscribeTheme;
        // The app menu is a component, not a child control, so the form
        // does not dispose it implicitly.
        FormClosed += (_, _) => appMenu.Dispose();
        DpiChanged += (_, _) => ApplyTheme(BrowserThemeManager.Instance.Current);
        ApplyTheme(BrowserThemeManager.Instance.Current);

        Load += OnLoad;
        FormClosing += OnFormClosing;
    }

    public event EventHandler<BrowserNewWindowRequestedEventArgs>? NewWindowRequested;
    public event EventHandler<BrowserNewWindowRequestedEventArgs>? NewPrivateWindowRequested;

    private async void OnLoad(object? sender, EventArgs args)
    {
        try
        {
            RestoreWindowState();
            await RestoreInitialTabsAsync();
        }
        catch (Exception error)
        {
            ShowStartupError(error);
        }
    }

    private const int WM_SETTINGCHANGE = 0x001A;
    private const int DWMWA_USE_IMMERSIVE_DARK_MODE = 20;
    private const int DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1 = 19;
    private const int DWMWA_BORDER_COLOR = 34;
    private const int DWMWA_CAPTION_COLOR = 35;
    private const int DWMWA_TEXT_COLOR = 36;

    [DllImport("dwmapi.dll", ExactSpelling = true)]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attribute, ref int value, int size);

    protected override void WndProc(ref Message message)
    {
        if (message.Msg == ActrChildWindowPresentation.ShortcutMessage)
        {
            HandleRendererShortcut(message);
            return;
        }
        // The system broadcasts WM_SETTINGCHANGE with "ImmersiveColorSet"
        // when the light/dark app mode flips. The manager compares before
        // raising, so N open windows receiving the broadcast still produce
        // a single theme cascade.
        if (message.Msg == WM_SETTINGCHANGE
            && string.Equals(
                Marshal.PtrToStringUni(message.LParam),
                "ImmersiveColorSet",
                StringComparison.OrdinalIgnoreCase))
        {
            BrowserThemeManager.Instance.RefreshFromSystem();
        }

        base.WndProc(ref message);
    }

    protected override void OnHandleCreated(EventArgs args)
    {
        base.OnHandleCreated(args);
        ApplyImmersiveTitleBar(BrowserThemeManager.Instance.Current);
    }

    protected override void OnShown(EventArgs args)
    {
        base.OnShown(args);
        ApplyImmersiveTitleBar(BrowserThemeManager.Instance.Current);
    }

    private void OnSystemThemeChanged(object? sender, EventArgs args)
    {
        ApplyTheme(BrowserThemeManager.Instance.Current);
    }

    private void OnFormClosedUnsubscribeTheme(object? sender, FormClosedEventArgs args)
    {
        BrowserThemeManager.Instance.Changed -= OnSystemThemeChanged;
    }

    /// <summary>
    /// Cascades the shared theme through the whole chrome stack, the caption
    /// bar and every tab's WebView2 profile (private-window profiles
    /// included). Runs at construction, on system theme change and on DPI
    /// change; consumers re-measure their metrics from DeviceDpi.
    /// </summary>
    private void ApplyTheme(BrowserTheme theme)
    {
        BackColor = theme.WindowBackground;
        webViewHost.BackColor = theme.PageBackground;
        // Global renderer so menu drop-downs (which do not inherit a parent
        // strip's renderer) follow the palette as well.
        ToolStripManager.Renderer = new BrowserToolStripRenderer(theme);
        appMenu.ApplyTheme(theme);
        contentHost.BackColor = theme.WindowBackground;
        var dpi = DeviceDpi;
        contentHost.Padding = new Padding(
            BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.PageSideInset, dpi),
            BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.PageTopInset, dpi),
            BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.PageSideInset, dpi),
            BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.PageBottomInset, dpi));
        toolbar.ApplyTheme(theme);
        findBar.ApplyTheme(theme);
        startPage.ApplyTheme(theme);
        overviewPanel.ApplyTheme(theme);
        statusOverlay.ApplyTheme(theme);
        contentHost.PerformLayout();
        ApplyPageRegions();
        ApplyImmersiveTitleBar(theme);
        foreach (var tab in tabs)
        {
            tab.InitializationError?.ApplyTheme(theme);
            ApplyWebViewColorScheme(tab, theme);
        }
    }

    private void OnPageContentResize(object? sender, EventArgs args)
    {
        if (sender is Control control)
        {
            ApplyRoundedRegion(control);
        }
    }

    /// <summary>
    /// Clips the page viewport (and the overview drawn over it) to the rounded
    /// card inside the light gray window background.
    /// </summary>
    private void ApplyPageRegions()
    {
        ApplyRoundedRegion(webViewHost);
        ApplyRoundedRegion(overviewPanel);
        foreach (Control child in webViewHost.Controls)
        {
            ApplyRoundedRegion(child);
        }
    }

    private static void ApplyRoundedRegion(Control control)
    {
        var width = control.ClientSize.Width;
        var height = control.ClientSize.Height;
        if (width <= 0 || height <= 0)
        {
            return;
        }

        var radius = BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.PageCornerRadius, control.DeviceDpi);
        radius = Math.Min(radius, Math.Min(width, height) / 2);
        var previous = control.Region;
        if (radius <= 0)
        {
            control.Region = null;
            previous?.Dispose();
            return;
        }

        var diameter = radius * 2;
        using var path = new GraphicsPath();
        path.AddArc(0, 0, diameter, diameter, 180, 90);
        path.AddArc(width - diameter, 0, diameter, diameter, 270, 90);
        path.AddArc(width - diameter, height - diameter, diameter, diameter, 0, 90);
        path.AddArc(0, height - diameter, diameter, diameter, 90, 90);
        path.CloseFigure();
        control.Region = new Region(path);
        previous?.Dispose();
    }

    /// <summary>
    /// Themes the native caption bar: immersive dark mode (attribute 20,
    /// pre-20H1 fallback 19) plus Windows 11 caption/text colors matched to
    /// the window background and bar foreground.
    /// </summary>
    private void ApplyImmersiveTitleBar(BrowserTheme theme)
    {
        if (!IsHandleCreated)
        {
            return;
        }

        var value = theme.IsDark ? 1 : 0;
        if (DwmSetWindowAttribute(Handle, DWMWA_USE_IMMERSIVE_DARK_MODE, ref value, sizeof(int)) != 0)
        {
            _ = DwmSetWindowAttribute(Handle, DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1, ref value, sizeof(int));
        }

        var captionColor = ToColorRef(theme.WindowBackground);
        _ = DwmSetWindowAttribute(Handle, DWMWA_CAPTION_COLOR, ref captionColor, sizeof(int));
        _ = DwmSetWindowAttribute(Handle, DWMWA_BORDER_COLOR, ref captionColor, sizeof(int));
        var textColor = ToColorRef(theme.BarForeground);
        _ = DwmSetWindowAttribute(Handle, DWMWA_TEXT_COLOR, ref textColor, sizeof(int));
    }

    private static int ToColorRef(Color color) => color.R | (color.G << 8) | (color.B << 16);

    private static void ApplyWebViewColorScheme(BrowserTab tab, BrowserTheme theme)
    {
        if (tab.WebView.CoreWebView2 is CoreWebView2 coreWebView)
        {
            coreWebView.Profile.PreferredColorScheme = theme.IsDark
                ? CoreWebView2PreferredColorScheme.Dark
                : CoreWebView2PreferredColorScheme.Light;
        }
    }

    private void OnFormClosing(object? sender, FormClosingEventArgs args)
    {
        if (shouldPersistWindowState && !startupFailed)
        {
            PersistWindowState();
        }

        if (shouldPersistSession && !startupFailed)
        {
            PersistSession();
        }

        if (isPrivateWindow && privateBrowserExited is null && webViewEnvironment is { } environment)
        {
            // The last WebView may release the profile as soon as it is disposed.
            privateBrowserExited = new(TaskCreationOptions.RunContinuationsAsynchronously);
            environment.BrowserProcessExited += OnPrivateBrowserExited;
        }

        var closingTabs = tabs.ToArray();
        tabs.Clear();
        activeTab = null;
        foreach (var session in startingActrSessions.ToArray())
            session.Dispose();
        foreach (var tab in closingTabs)
            tab.Dispose();

        browserSyncScheduler.Dispose();
        // The overview panel only borrows the shared start-page image; this
        // window owns it, so it is released here with the other resources.
        startPageSnapshot?.Dispose();
        startPageSnapshot = null;
    }

    private void OnPrivateBrowserExited(object? sender, CoreWebView2BrowserProcessExitedEventArgs args) =>
        privateBrowserExited?.TrySetResult();

    internal async Task DeletePrivateProfileAsync()
    {
        if (!isPrivateWindow)
            return;

        try
        {
            if (BrowserProfilePolicy.TryDeleteUserDataFolder(userDataFolder) || !Directory.Exists(userDataFolder))
                return;

            if (privateBrowserExited is { } exited)
                await Task.WhenAny(exited.Task, Task.Delay(TimeSpan.FromSeconds(5)));

            if (!BrowserProfilePolicy.TryDeleteUserDataFolder(userDataFolder) && Directory.Exists(userDataFolder))
                Trace.TraceWarning("Could not remove the private browser profile after closing the window.");
        }
        finally
        {
            if (privateBrowserExited is not null && webViewEnvironment is { } environment)
                environment.BrowserProcessExited -= OnPrivateBrowserExited;
        }
    }

    private static void ConfigureWebView(CoreWebView2 coreWebView)
    {
        coreWebView.Settings.AreDefaultContextMenusEnabled = true;
        coreWebView.Settings.AreDefaultScriptDialogsEnabled = false;
        coreWebView.Settings.AreDevToolsEnabled = true;
        coreWebView.Settings.IsStatusBarEnabled = false;
        coreWebView.Settings.IsZoomControlEnabled = true;
    }

    private void WireTabStrip()
    {
        toolbar.TabStrip.TabSelected += (_, args) =>
        {
            if (args.IdentityClick && activeTab is { PendingRealmAddress: null, IsUnavailable: false } source
                && source.Id == args.TabId && source.ActrContent?.DiscoverySource is not null)
            {
                DismissOverview();
                _ = CreateTabAsync($"{NavigationPolicy.ActrDiscoveryAddress}/{args.TabId:D}");
            }
            else
                SelectTabFromStrip(args.TabId);
        };
        toolbar.TabStrip.TabCloseRequested += async (_, args) => await CloseTabAsync(args.TabId);
        toolbar.TabStrip.OtherTabsCloseRequested += async (_, args) => await CloseOtherTabsAsync(args.TabId);
        toolbar.TabStrip.TabMoveRequested += (_, args) => MoveTab(args.TabId, args.Index, args.TargetGroupId);
        toolbar.TabStrip.GroupCreateFromTabRequested += (_, args) => CreateGroupFromTab(args.TabId);
        toolbar.TabStrip.TabAddToGroupRequested += (_, args) => AddTabToGroup(args.TabId, args.GroupId);
        toolbar.TabStrip.TabRemoveFromGroupRequested += (_, args) => RemoveTabFromGroup(args.TabId);
        toolbar.TabStrip.GroupToggleCollapseRequested += (_, args) => ToggleGroupCollapsed(args.GroupId);
        toolbar.TabStrip.GroupUpdateRequested += (_, args) => UpdateGroup(args.GroupId, args.Name, args.Color);
        toolbar.TabStrip.GroupNewTabRequested += (_, args) => _ = NewTabInGroupAsync(args.GroupId);
        toolbar.TabStrip.GroupUngroupRequested += (_, args) => UngroupTabs(args.GroupId);
        toolbar.TabStrip.GroupCloseRequested += async (_, args) => await CloseGroupAsync(args.GroupId);
    }

    private void SelectTabFromStrip(Guid id)
    {
        if (overviewPanel.Visible && activeTab?.Id == id)
        {
            HideTabOverview();
            return;
        }
        DismissOverview();
        ActivateTab(id);
    }

    private void WireOverview()
    {
        // Click-to-focus dismisses the overview; closing a card keeps it
        // open (the SyncTabStrip cascade refreshes the remaining grid).
        overviewPanel.TabSelected += (_, args) => SelectTabFromStrip(args.TabId);
        overviewPanel.TabCloseRequested += async (_, args) => await CloseTabAsync(args.TabId);
        overviewPanel.NewTabRequested += (_, _) => RequestNewTab();
    }

    private void MoveTab(Guid id, int index, Guid? targetGroupId = null)
    {
        var source = tabs.FindIndex(tab => tab.Id == id);
        if (source < 0 || index < 0 || index >= tabs.Count)
            return;
        var tab = tabs[source];
        var groupChanged = tab.GroupId != targetGroupId;
        if (source == index && !groupChanged)
            return;
        tabs.RemoveAt(source);
        tabs.Insert(index, tab);
        tab.GroupId = targetGroupId;
        NormalizeGroupContiguity();
        PruneEmptyGroups();
        SyncTabStrip();
        if (tab == activeTab)
            toolbar.TabStrip.RevealActiveTab();
    }

    private void CreateGroupFromTab(Guid tabId)
    {
        var tab = tabs.FirstOrDefault(t => t.Id == tabId);
        if (tab is null)
            return;
        var previousGroupId = tab.GroupId;
        var group = new BrowserTabGroup(name: "", color: BrowserTabGroupColor.Blue);
        tabGroups.Add(group);
        tab.GroupId = group.Id;
        if (previousGroupId is { } oldGid)
            MoveTabOutOfGroup(tab, oldGid);
        NormalizeGroupContiguity();
        PruneEmptyGroups();
        SyncTabStrip();
        if (tab == activeTab)
            toolbar.TabStrip.RevealActiveTab();
    }

    private void AddTabToGroup(Guid tabId, Guid groupId)
    {
        if (tabGroups.All(g => g.Id != groupId))
            return;
        var sourceIndex = tabs.FindIndex(t => t.Id == tabId);
        if (sourceIndex < 0)
            return;
        var tab = tabs[sourceIndex];
        tab.GroupId = groupId;
        tabs.RemoveAt(sourceIndex);
        var lastMember = tabs.FindLastIndex(t => t.GroupId == groupId);
        if (lastMember >= 0)
            tabs.Insert(lastMember + 1, tab);
        else
            tabs.Insert(Math.Min(sourceIndex, tabs.Count), tab);
        PruneEmptyGroups();
        SyncTabStrip();
        if (tab == activeTab)
            toolbar.TabStrip.RevealActiveTab();
    }

    private void RemoveTabFromGroup(Guid tabId)
    {
        var tab = tabs.FirstOrDefault(t => t.Id == tabId);
        if (tab is null || tab.GroupId is not { } oldGroupId)
            return;
        tab.GroupId = null;
        MoveTabOutOfGroup(tab, oldGroupId);
        PruneEmptyGroups();
        SyncTabStrip();
        if (tab == activeTab)
            toolbar.TabStrip.RevealActiveTab();
    }

    private void MoveTabOutOfGroup(BrowserTab tab, Guid oldGroupId)
    {
        var index = tabs.IndexOf(tab);
        var lastRemaining = tabs.FindLastIndex(t => t.GroupId == oldGroupId && t.Id != tab.Id);
        if (index >= 0 && lastRemaining > index)
        {
            tabs.RemoveAt(index);
            tabs.Insert(lastRemaining, tab);
        }
    }

    private void NormalizeGroupContiguity()
    {
        // Ensure every group's members form a single contiguous run.
        var seenGroups = new HashSet<Guid>();
        var reordered = new List<BrowserTab>(tabs.Count);
        foreach (var tab in tabs)
        {
            if (tab.GroupId is not { } gid)
            {
                reordered.Add(tab);
            }
            else if (seenGroups.Add(gid))
            {
                foreach (var member in tabs)
                {
                    if (member.GroupId == gid)
                        reordered.Add(member);
                }
            }
        }
        tabs.Clear();
        tabs.AddRange(reordered);
    }

    private void SyncTabStripAfterGroupChange()
    {
        SyncTabStrip();
        toolbar.TabStrip.EnsureActiveTabVisible();
    }

    private void ToggleGroupCollapsed(Guid groupId)
    {
        var group = tabGroups.FirstOrDefault(g => g.Id == groupId);
        if (group is null)
            return;
        group.IsCollapsed = !group.IsCollapsed;
        SyncTabStripAfterGroupChange();
    }

    private void UpdateGroup(Guid groupId, string? name, BrowserTabGroupColor? color)
    {
        var group = tabGroups.FirstOrDefault(g => g.Id == groupId);
        if (group is null)
            return;
        if (name is not null)
            group.Name = name.Trim();
        if (color is { } c)
            group.Color = c;
        SyncTabStripAfterGroupChange();
    }

    private async Task NewTabInGroupAsync(Guid groupId)
    {
        var group = tabGroups.FirstOrDefault(g => g.Id == groupId);
        if (group is null)
            return;
        group.IsCollapsed = false;
        DismissOverview();
        var created = await CreateTabAsync(null, activation: TabActivation.NewBlank);
        if (tabs.Contains(created) && tabGroups.Any(g => g.Id == groupId))
        {
            created.GroupId = groupId;
            NormalizeGroupContiguity();
            SyncTabStrip();
            if (activeTab == created)
                toolbar.TabStrip.RevealActiveTab();
        }
    }

    private void UngroupTabs(Guid groupId)
    {
        foreach (var tab in tabs.Where(t => t.GroupId == groupId))
            tab.GroupId = null;
        tabGroups.RemoveAll(g => g.Id == groupId);
        SyncTabStripAfterGroupChange();
    }

    private async Task CloseGroupAsync(Guid groupId)
    {
        var memberIds = tabs.Where(t => t.GroupId == groupId).Select(t => t.Id).ToList();
        foreach (var memberId in memberIds)
            await CloseTabAsync(memberId);
        PruneEmptyGroups();
        SyncTabStripAfterGroupChange();
    }

    private void PruneEmptyGroups()
    {
        tabGroups.RemoveAll(g => tabs.All(t => t.GroupId != g.Id));
    }

    private async Task CloseOtherTabsAsync(Guid id)
    {
        if (!tabs.Any(tab => tab.Id == id))
            return;
        SelectTabFromStrip(id);
        foreach (var otherId in tabs.Where(tab => tab.Id != id).Select(tab => tab.Id).ToArray())
            await CloseTabAsync(otherId);
    }

    private void WireToolbar()
    {
        toolbar.Leave += (_, _) =>
        {
            if (isFullScreen)
                toolbar.Visible = false;
        };
        // There is no Home button (Chrome default); home stays a menu
        // command plus Alt+Home.
        toolbar.NewTabRequested += (_, _) => ExecuteCommand(BrowserMenuCommand.NewTab);
        toolbar.OverviewToggleRequested += (_, _) => ExecuteCommand(BrowserMenuCommand.ToggleTabOverview);
        toolbar.CloseActiveTabRequested += (_, _) => ExecuteCommand(BrowserMenuCommand.CloseTab);
        toolbar.BackRequested += (_, _) => ExecuteCommand(BrowserMenuCommand.Back);
        toolbar.ForwardRequested += (_, _) => ExecuteCommand(BrowserMenuCommand.Forward);
        toolbar.ReloadRequested += (_, _) => ExecuteCommand(BrowserMenuCommand.Reload);
        toolbar.BookmarkRequested += (_, _) => ExecuteCommand(BrowserMenuCommand.BookmarkPage);
        toolbar.BindAppMenu(appMenu);
        toolbar.AddressRequested += (_, args) => NavigateAddress(args.Address);
    }

    /// <summary>
    /// Single command router: every compact-menu click and every keyboard
    /// shortcut lands here, so command behavior cannot fork between input
    /// paths. The argument channel carries per-item data that a bare enum
    /// cannot express — currently the search engine id.
    /// </summary>
    private void ExecuteCommand(BrowserMenuCommand command, string? argument = null)
    {
        if (activeTab?.RendererPresentation is not null)
        {
            if (command is BrowserMenuCommand.Back or BrowserMenuCommand.Forward or BrowserMenuCommand.Find
                or BrowserMenuCommand.FindNext or BrowserMenuCommand.FindPrevious or BrowserMenuCommand.Print
                or BrowserMenuCommand.SavePdf or BrowserMenuCommand.DevTools or BrowserMenuCommand.ZoomIn
                or BrowserMenuCommand.ZoomOut or BrowserMenuCommand.ZoomReset)
                return;
        }
        switch (command)
        {
            case BrowserMenuCommand.NewTab:
                RequestNewTab();
                break;
            case BrowserMenuCommand.NewWindow:
                RequestNewWindow();
                break;
            case BrowserMenuCommand.NewPrivateWindow:
                RequestNewPrivateWindow();
                break;
            case BrowserMenuCommand.CloseTab:
                RequestCloseActiveTab();
                break;
            case BrowserMenuCommand.ReopenClosedTab:
                ReopenClosedTab();
                break;
            case BrowserMenuCommand.DuplicateTab:
                DuplicateActiveTab();
                break;
            case BrowserMenuCommand.OpenFile:
                OpenLocalFile();
                break;
            case BrowserMenuCommand.CopyAddress:
                CopyActivePageAddress();
                break;
            case BrowserMenuCommand.OpenInDefaultBrowser:
                OpenActivePageInDefaultBrowser();
                break;
            case BrowserMenuCommand.SavePdf:
                _ = SaveActiveTabAsPdfAsync();
                break;
            case BrowserMenuCommand.Print:
                PrintActiveTab();
                break;
            case BrowserMenuCommand.Exit:
                Close();
                break;
            case BrowserMenuCommand.Back:
                NavigateBack();
                break;
            case BrowserMenuCommand.Forward:
                NavigateForward();
                break;
            case BrowserMenuCommand.Home:
                NavigateHomeDocument();
                break;
            case BrowserMenuCommand.ShowHistory:
                _ = OpenLibraryTabAsync(NavigationPolicy.HistoryAddress);
                break;
            case BrowserMenuCommand.BookmarkPage:
                ToggleActivePageBookmark();
                break;
            case BrowserMenuCommand.ShowBookmarks:
                _ = OpenLibraryTabAsync(NavigationPolicy.BookmarksAddress);
                break;
            case BrowserMenuCommand.Reload:
                ReloadActiveTab();
                break;
            case BrowserMenuCommand.Stop:
                StopLoadingActiveTab();
                break;
            case BrowserMenuCommand.ZoomIn:
                ZoomInActiveTab();
                break;
            case BrowserMenuCommand.ZoomOut:
                ZoomOutActiveTab();
                break;
            case BrowserMenuCommand.ZoomReset:
                ResetActiveTabZoom();
                break;
            case BrowserMenuCommand.FullScreen:
                ToggleBrowserFullScreen();
                break;
            case BrowserMenuCommand.ToggleTabOverview:
                ToggleTabOverview();
                break;
            case BrowserMenuCommand.Find:
                OpenFindBar();
                break;
            case BrowserMenuCommand.FindNext:
                RepeatFind(forward: true);
                break;
            case BrowserMenuCommand.FindPrevious:
                RepeatFind(forward: false);
                break;
            case BrowserMenuCommand.FocusAddress:
                DismissOverview();
                DirectFocus(BrowserFocusTarget.Address);
                break;
            case BrowserMenuCommand.DevTools:
                OpenDeveloperTools();
                break;
            case BrowserMenuCommand.OpenDownloadsFolder:
                OpenDownloadsFolder();
                break;
            case BrowserMenuCommand.OpenLastDownload:
                OpenLastDownload();
                break;
            case BrowserMenuCommand.RevealLastDownload:
                RevealLastDownloadInFolder();
                break;
            case BrowserMenuCommand.SelectSearchEngine:
                if (!string.IsNullOrWhiteSpace(argument))
                {
                    SetSearchEngine(argument);
                }

                break;
            case BrowserMenuCommand.RestoreSessionToggle:
                SetRestorePreviousSession(!startupSettingsSnapshot.RestorePreviousSession);
                break;
            case BrowserMenuCommand.BlockAdsToggle:
                ToggleContentBlocking();
                break;
            case BrowserMenuCommand.ExportLogs:
                _ = ExportLogsAsync();
                break;
            case BrowserMenuCommand.ConfigureSync:
                ConfigureBrowserSyncConnection();
                break;
            case BrowserMenuCommand.SyncNow:
                _ = SyncBrowserDataNowAsync();
                break;
            case BrowserMenuCommand.SyncStatus:
                ShowBrowserSyncStatus();
                break;
            case BrowserMenuCommand.ClearBrowsingData:
                _ = ClearBrowsingDataAsync();
                break;
            case BrowserMenuCommand.ResetGuestPermissions:
                ResetGuestPermissions();
                break;
        }
    }

    private void WireFindBar()
    {
        findBar.FindRequested += async (_, args) => await FindInActiveTabAsync(args.Query, args.Forward);
        findBar.CloseRequested += (_, _) => CloseFindBar();
        findBar.Leave += (_, _) =>
        {
            if (!overviewPanel.Visible && !toolbar.OverviewButtonFocused && fullScreenOrigin is null)
                findOrigin = null;
        };
    }

    /// <summary>
    /// Sole owner of keyboard command handling: primaries and aliases from
    /// the menu model route into ExecuteCommand (the app menu never
    /// registers ShortcutKeys, so key handling cannot fork between the menu
    /// and this method), Escape resolves through BrowserEscapePolicy, and
    /// Alt+E/Alt+F/F10 open the compact app menu (Chrome/Edge convention).
    /// </summary>
    protected override bool ProcessCmdKey(ref Message message, Keys keyData)
    {
        if (TryHandleAppShortcut(keyData))
        {
            return true;
        }

        return base.ProcessCmdKey(ref message, keyData);
    }

    /// <summary>
    /// Shared routing for WinForms, WebView2 and the RNW child window.
    /// </summary>
    private bool TryHandleAppShortcut(Keys keyData)
    {
        if (TryHandleTabShortcut(keyData))
        {
            return true;
        }

        switch (keyData)
        {
            case Keys.Alt | Keys.E:
            case Keys.Alt | Keys.F:
            case Keys.F10:
                toolbar.ShowAppMenu(appMenu);
                return true;
            case Keys.Control | Keys.L:
                ExecuteCommand(BrowserMenuCommand.FocusAddress);
                return true;
            case Keys.Control | Keys.T:
                ExecuteCommand(BrowserMenuCommand.NewTab);
                return true;
            case Keys.Control | Keys.N:
                ExecuteCommand(BrowserMenuCommand.NewWindow);
                return true;
            case Keys.Control | Keys.Shift | Keys.N:
                ExecuteCommand(BrowserMenuCommand.NewPrivateWindow);
                return true;
            case Keys.Control | Keys.W:
                ExecuteCommand(BrowserMenuCommand.CloseTab);
                return true;
            case Keys.Control | Keys.Shift | Keys.T:
                ExecuteCommand(BrowserMenuCommand.ReopenClosedTab);
                return true;
            case Keys.Control | Keys.F:
                ExecuteCommand(BrowserMenuCommand.Find);
                return true;
            case Keys.F3:
                ExecuteCommand(BrowserMenuCommand.FindNext);
                return true;
            case Keys.Shift | Keys.F3:
                ExecuteCommand(BrowserMenuCommand.FindPrevious);
                return true;
            case Keys.Control | Keys.O:
                ExecuteCommand(BrowserMenuCommand.OpenFile);
                return true;
            case Keys.Control | Keys.P:
                ExecuteCommand(BrowserMenuCommand.Print);
                return true;
            case Keys.Control | Keys.S:
                ExecuteCommand(BrowserMenuCommand.SavePdf);
                return true;
            case Keys.Control | Keys.R:
            case Keys.F5:
                ExecuteCommand(BrowserMenuCommand.Reload);
                return true;
            case Keys.Escape:
                if (toolbar.IsComposing)
                    return false;
                statusOverlay.HideStatus();
                if (!overviewPanel.Visible && toolbar.CancelAddressEdit())
                    return true;
                switch (BrowserEscapePolicy.Resolve(
                    overviewPanel.Visible,
                    findBar.Visible,
                    isPageFullScreen,
                    isBrowserFullScreen,
                    activeTab?.IsNavigating == true))
                {
                    case BrowserEscapeAction.DismissOverview:
                        HideTabOverview();
                        break;
                    case BrowserEscapeAction.CloseFindBar:
                        CloseFindBar();
                        break;
                    case BrowserEscapeAction.ExitFullScreen:
                        RequestExitFullScreen();
                        break;
                    case BrowserEscapeAction.Stop:
                        ExecuteCommand(BrowserMenuCommand.Stop);
                        break;
                }

                return true;
            case Keys.Control | Keys.Oemplus:
            case Keys.Control | Keys.Shift | Keys.Oemplus:
            case Keys.Control | Keys.Add:
                ExecuteCommand(BrowserMenuCommand.ZoomIn);
                return true;
            case Keys.Control | Keys.OemMinus:
            case Keys.Control | Keys.Subtract:
                ExecuteCommand(BrowserMenuCommand.ZoomOut);
                return true;
            case Keys.Control | Keys.D0:
            case Keys.Control | Keys.NumPad0:
                ExecuteCommand(BrowserMenuCommand.ZoomReset);
                return true;
            case Keys.Alt | Keys.Left:
                ExecuteCommand(BrowserMenuCommand.Back);
                return true;
            case Keys.Alt | Keys.Right:
                ExecuteCommand(BrowserMenuCommand.Forward);
                return true;
            case Keys.Alt | Keys.Home:
                ExecuteCommand(BrowserMenuCommand.Home);
                return true;
            case Keys.Control | Keys.H:
                ExecuteCommand(BrowserMenuCommand.ShowHistory);
                return true;
            case Keys.Control | Keys.D:
                ExecuteCommand(BrowserMenuCommand.BookmarkPage);
                return true;
            case Keys.Control | Keys.Shift | Keys.O:
                ExecuteCommand(BrowserMenuCommand.ShowBookmarks);
                return true;
            case Keys.F11:
                ExecuteCommand(BrowserMenuCommand.FullScreen);
                return true;
            case Keys.Control | Keys.Shift | Keys.A:
                ExecuteCommand(BrowserMenuCommand.ToggleTabOverview);
                return true;
            case Keys.Control | Keys.Shift | Keys.I:
                ExecuteCommand(BrowserMenuCommand.DevTools);
                return true;
            case Keys.Control | Keys.J:
                ExecuteCommand(BrowserMenuCommand.OpenDownloadsFolder);
                return true;
            case Keys.Control | Keys.Shift | Keys.Delete:
                ExecuteCommand(BrowserMenuCommand.ClearBrowsingData);
                return true;
        }

        return false;
    }

    private void WireWebViewEvents(BrowserTab tab, CoreWebView2 coreWebView)
    {
        // The WinForms WebView2 wrapper re-surfaces browser accelerator
        // keys (Ctrl/Alt combos, function keys) as KeyDown while the page
        // owns focus; regular typing never reaches this handler. Routing
        // them through TryHandleAppShortcut keeps shortcuts working after
        // focus moves into page content. Escape stays visible to the page
        // (sites dismiss their own UI with it); other handled accelerators
        // are consumed so the browser default cannot fire twice.
        tab.WebView.KeyDown += (_, e) =>
        {
            if (TryHandleAppShortcut(e.KeyData) && e.KeyData != Keys.Escape)
            {
                e.Handled = true;
                e.SuppressKeyPress = true;
            }
        };

        coreWebView.AddWebResourceRequestedFilter(
            "*",
            CoreWebView2WebResourceContext.All,
            CoreWebView2WebResourceRequestSourceKinds.Document);
        coreWebView.WebResourceRequested += (_, args) =>
            HandleWebResourceRequested(coreWebView, args);

        var security = new WebTabSecurity(coreWebView, tab, () => UpdateTabBadge(tab));
        coreWebView.NavigationStarting += (_, args) =>
            HandleNavigationStarting(tab, args);

        coreWebView.NavigationCompleted += (_, args) =>
        {
            if (tab.IsShowingStartPage || tab.RendererPresentation is not null || tab.PendingRealmAddress is not null
                || args.NavigationId != tab.WebNavigationId)
                return;
            tab.IsLoading = false;
            if (!args.IsSuccess)
            {
                var errorStatus = args.WebErrorStatus.ToString();
                if (!BrowserNavigationErrorPolicy.ShouldShowErrorDocument(errorStatus))
                {
                    // Superseded or stopped navigation: keep the current
                    // document (Chrome behavior); an error page here would
                    // clobber the newer navigation already in flight.
                    SyncActiveTabUi();
                    SyncTabStrip();
                    return;
                }

                ShowNavigationError(tab, errorStatus);
                return;
            }

            SyncActiveTabUi();
            SyncTabStrip();
            if (!tab.IsShowingErrorPage)
            {
                RecordHistoryVisit(tab);
                if (coreWebView.Source.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
                    _ = security.ObserveAsync(args.NavigationId);
            }
            // macOS refreshes the tab's single latest snapshot on navigation
            // completion after a short render delay.
            ScheduleSnapshotCapture(tab, 500);
        };

        coreWebView.HistoryChanged += (_, _) =>
            SyncActiveTabUi();

        coreWebView.DownloadStarting += (_, args) =>
            downloadManager.HandleDownloadStarting(args);

        coreWebView.PermissionRequested += (_, args) =>
            permissionManager.HandlePermissionRequested(args);

        coreWebView.ScriptDialogOpening += (_, args) =>
        {
            var navigationId = tab.WebNavigationId;
            scriptDialogManager.Handle(args, () => !Disposing && !IsDisposed
                && activeTab == tab && tab.RendererPresentation is null && tab.WebNavigationId == navigationId);
        };

        coreWebView.ContainsFullScreenElementChanged += (_, _) =>
            SyncFullScreenState(tab);

        coreWebView.NewWindowRequested += (_, args) =>
        {
            args.Handled = true;
            if (tab.IsShowingStartPage || tab.RendererPresentation is not null)
                return;

            var activation = BrowserFocusPolicy.ForPopup(
                activeTab == tab && CanDirectFocus && !overviewPanel.Visible,
                tab.WebView.ContainsFocus, args.IsUserInitiated);
            _ = OpenNewWindowRequestAsync(args.Uri, activation);
        };

        coreWebView.SourceChanged += (_, args) =>
        {
            if (tab.IsShowingStartPage || tab.RendererPresentation is not null || tab.PendingRealmAddress is not null)
                return;
            if (!string.IsNullOrWhiteSpace(coreWebView.Source)
                && !NavigationPolicy.IsGeneratedDocumentUri(coreWebView.Source))
            {
                tab.Address = coreWebView.Source;
            }

            SyncActiveTabUi();
            // SourceChanged also fires for full navigations, before
            // ContentLoading, while the outgoing document still shows. Only a
            // same-document (SPA) change is final here and gets the short
            // debounce; a full navigation is captured by its
            // NavigationCompleted instead, so the preview can never capture
            // the previous page.
            if (!args.IsNewDocument)
            {
                ScheduleSnapshotCapture(tab, 300);
            }
        };

        coreWebView.StatusBarTextChanged += (_, _) =>
            SyncStatusBarText(tab);

        coreWebView.FaviconChanged += async (_, _) =>
            await UpdateTabFaviconAsync(tab);

        coreWebView.DocumentTitleChanged += (_, _) =>
        {
            if (tab.IsShowingStartPage || tab.RendererPresentation is not null || tab.PendingRealmAddress is not null)
                return;
            tab.Title = string.IsNullOrWhiteSpace(coreWebView.DocumentTitle)
                ? BrowserStrings.Get("tab.defaultTitle")
                : coreWebView.DocumentTitle;
            SyncActiveTabUi();
            SyncTabStrip();
        };

        coreWebView.ProcessFailed += (_, args) =>
            HandleProcessFailed(tab, args.ProcessFailedKind.ToString());
    }

    /// <summary>
    /// Refreshes the favicon for a tab from WebView2. The tab owns
    /// the decoded bitmap (disposed on replacement and with the tab); on a
    /// failed fetch or undecodable data the previous icon is kept, and the
    /// strip uses a site glyph for tabs that never produce one.
    /// </summary>
    private async Task UpdateTabFaviconAsync(BrowserTab tab)
    {
        if (tab.IsShowingStartPage || tab.LibraryContent is not null || tab.WebView.CoreWebView2 is not CoreWebView2 coreWebView)
        {
            return;
        }

        try
        {
            using var faviconStream = await coreWebView.GetFaviconAsync(CoreWebView2FaviconImageFormat.Png);
            if (tab.IsShowingStartPage || tab.LibraryContent is not null)
                return;
            if (faviconStream is null || faviconStream.Length == 0)
            {
                tab.Favicon = null;
            }
            else
            {
                using var decodedImage = Image.FromStream(faviconStream);
                // Copy the pixels: GDI+ images keep their source stream
                // alive, and the WebView2 stream is disposed right here.
                tab.Favicon = new Bitmap(decodedImage);
            }
        }
        catch (ArgumentException)
        {
            return;
        }
        catch (NotSupportedException)
        {
            return;
        }
        catch (ObjectDisposedException)
        {
            return;
        }
        catch (InvalidOperationException)
        {
            return;
        }
        catch (COMException)
        {
            return;
        }

        if (tabs.Contains(tab))
        {
            SyncTabStrip();
        }
    }

    /// <summary>
    /// Refreshes the overview snapshot from the current renderer. WebView2 is skipped
    /// while CoreWebView2 is uninitialized (nothing to capture yet); on a
    /// failed capture or undecodable data the prior bitmap is kept, so a
    /// card degrades to stale-but-real content instead of a placeholder.
    /// The tab owns the decoded bitmap (disposed on replacement and with
    /// the tab).
    /// </summary>
    private async Task CaptureTabSnapshotAsync(BrowserTab tab)
    {
        if (tab.RendererPresentation is { } presentation)
        {
            await CaptureRendererSnapshotAsync(tab, presentation);
            return;
        }
        if (tab.WebView.CoreWebView2 is not CoreWebView2 coreWebView)
        {
            return;
        }

        try
        {
            using var previewStream = new MemoryStream();
            await coreWebView.CapturePreviewAsync(
                CoreWebView2CapturePreviewImageFormat.Png,
                previewStream);
            if (!tabs.Contains(tab) || tab.RendererPresentation is not null || tab.IsShowingStartPage || previewStream.Length == 0)
            {
                return;
            }

            previewStream.Position = 0;
            using var decodedImage = Image.FromStream(previewStream);
            // Copy the pixels: GDI+ images keep their source stream alive,
            // and the capture stream is disposed right here.
            tab.Snapshot = new Bitmap(decodedImage);
        }
        catch (ArgumentException)
        {
            return;
        }
        catch (NotSupportedException)
        {
            return;
        }
        catch (ObjectDisposedException)
        {
            return;
        }
        catch (InvalidOperationException)
        {
            return;
        }
        catch (COMException)
        {
            return;
        }

        if (overviewPanel.Visible && tabs.Contains(tab))
        {
            SyncOverview();
        }
    }

    private async Task CaptureRendererSnapshotAsync(BrowserTab tab, IActrTabPresentation presentation)
    {
        // Limit concurrent GPU readbacks, even when a session restores many tabs.
        if (tab.LibraryContent is { IsReady: false } || !pendingSnapshots.Add(presentation))
            return;
        await snapshotReader.WaitAsync();
        try
        {
            if (tab.RendererPresentation != presentation || !tabs.Contains(tab))
                return;
            await ApplyRendererSnapshotAsync(tab, presentation, presentation.CaptureSnapshotAsync());
        }
        catch (Exception error) when (error is IOException or InvalidDataException or InvalidOperationException
            or OperationCanceledException or ArgumentException or ExternalException)
        {
            Trace.TraceWarning("Could not refresh RNW thumbnail for tab {0}: {1}", tab.Id, error.Message);
        }
        finally
        {
            pendingSnapshots.Remove(presentation);
            snapshotReader.Release();
        }
    }

    private async Task ApplyRendererSnapshotAsync(BrowserTab tab, IActrTabPresentation presentation, Task<Bitmap> readback)
    {
        var image = await readback;
        if (tab.RendererPresentation != presentation || !tabs.Contains(tab))
        {
            image.Dispose();
            return;
        }
        tab.Snapshot = image;
        if (overviewPanel.Visible)
            SyncOverview();
    }

    /// <summary>
    /// Schedules a debounced overview snapshot refresh for a tab, matching the
    /// macOS capture cadence: navigation completion and same-document URL
    /// changes each coalesce into one delayed capture per tab.
    /// </summary>
    private void ScheduleSnapshotCapture(BrowserTab tab, int delayMilliseconds)
    {
        if (snapshotCaptureSchedules.Remove(tab.Id, out var previous))
        {
            previous.Cancel();
            previous.Dispose();
        }

        var cts = new CancellationTokenSource();
        snapshotCaptureSchedules[tab.Id] = cts;
        _ = CaptureSnapshotAfterDelayAsync(tab, delayMilliseconds, cts.Token);
    }

    private async Task CaptureSnapshotAfterDelayAsync(BrowserTab tab, int delayMilliseconds, CancellationToken token)
    {
        try
        {
            await Task.Delay(delayMilliseconds, token);
        }
        catch (OperationCanceledException)
        {
            return;
        }

        if (token.IsCancellationRequested || !tabs.Contains(tab))
        {
            return;
        }

        if (tab.IsShowingStartPage)
        {
            CaptureStartPageSnapshot();
            return;
        }

        await CaptureTabSnapshotAsync(tab);
    }

    private void CancelSnapshotCapture(BrowserTab tab)
    {
        if (snapshotCaptureSchedules.Remove(tab.Id, out var cts))
        {
            cts.Cancel();
            cts.Dispose();
        }
    }

    /// <summary>
    /// Captures the Start Page once into the window-owned bitmap every
    /// start-page card borrows, so its cards match macOS's single shared
    /// native snapshot instead of a full viewport copy per start-page tab.
    /// </summary>
    private void CaptureStartPageSnapshot()
    {
        if (!startPage.IsHandleCreated || startPage.Width <= 0 || startPage.Height <= 0)
        {
            return;
        }

        Bitmap? captured = null;
        try
        {
            captured = new Bitmap(startPage.Width, startPage.Height);
            startPage.DrawToBitmap(captured, new Rectangle(0, 0, captured.Width, captured.Height));
        }
        catch (ArgumentException)
        {
            captured?.Dispose();
            return;
        }
        catch (InvalidOperationException)
        {
            captured?.Dispose();
            return;
        }
        catch (ExternalException)
        {
            captured?.Dispose();
            return;
        }

        var previous = startPageSnapshot;
        startPageSnapshot = captured;
        if (overviewPanel.Visible)
        {
            SyncOverview();
        }
        previous?.Dispose();
    }

    private void ScheduleStartPageSnapshot()
    {
        startPageSnapshotSchedule?.Cancel();
        startPageSnapshotSchedule?.Dispose();
        var cts = new CancellationTokenSource();
        startPageSnapshotSchedule = cts;
        _ = CaptureStartPageAfterDelayAsync(cts.Token);
    }

    private async Task CaptureStartPageAfterDelayAsync(CancellationToken token)
    {
        try
        {
            await Task.Delay(500, token);
        }
        catch (OperationCanceledException)
        {
            return;
        }

        if (!token.IsCancellationRequested)
        {
            CaptureStartPageSnapshot();
        }
    }

    private void ScheduleResizeSnapshotCapture()
    {
        resizeSnapshotSchedule?.Cancel();
        resizeSnapshotSchedule?.Dispose();
        var cts = new CancellationTokenSource();
        resizeSnapshotSchedule = cts;
        _ = CaptureAfterResizeAsync(cts.Token);
    }

    private async Task CaptureAfterResizeAsync(CancellationToken token)
    {
        try
        {
            await Task.Delay(350, token);
        }
        catch (OperationCanceledException)
        {
            return;
        }

        if (token.IsCancellationRequested || activeTab is not BrowserTab tab)
        {
            return;
        }

        if (tab.IsShowingStartPage)
        {
            CaptureStartPageSnapshot();
        }
        else
        {
            await CaptureTabSnapshotAsync(tab);
        }
    }

    protected override void OnResize(EventArgs args)
    {
        base.OnResize(args);
        ScheduleResizeSnapshotCapture();
    }

    private void HandleWebResourceRequested(CoreWebView2 coreWebView, CoreWebView2WebResourceRequestedEventArgs args)
    {
        if (!contentBlockingEnabled
            || !BrowserContentBlockingPolicy.ShouldBlock(args.Request.Uri, args.ResourceContext.ToString()))
        {
            return;
        }

        args.Response = coreWebView.Environment.CreateWebResourceResponse(
            new MemoryStream(Array.Empty<byte>()),
            BrowserContentBlockingPolicy.BlockedStatusCode,
            BrowserContentBlockingPolicy.BlockedReasonPhrase,
            BrowserContentBlockingPolicy.BlockedResponseHeaders);
    }

    private void HandleProcessFailed(BrowserTab tab, string processFailedKind)
    {
        if (!tabs.Contains(tab) || tab.IsShowingStartPage || tab.RendererPresentation is not null
            || tab.RealmNavigation is not null || tab.PendingRealmAddress is not null)
            return;

        tab.IsLoading = false;
        if (!BrowserProcessFailurePolicy.ShouldReloadTab(processFailedKind))
        {
            if (activeTab == tab)
            {
                ShowTransientStatus(BrowserProcessFailurePolicy.FormatStatus(processFailedKind));
            }

            SyncActiveTabUi();
            SyncTabStrip();
            return;
        }

        if (activeTab == tab)
        {
            ShowTransientStatus(BrowserProcessFailurePolicy.FormatRecoveryStatus(processFailedKind));
        }

        try
        {
            if (NavigationPolicy.IsHomeAddress(tab.Address))
            {
                NavigateHomeDocument(tab);
            }
            else
            {
                tab.WebView.CoreWebView2.Reload();
                SyncActiveTabUi();
                SyncTabStrip();
            }
        }
        catch (ObjectDisposedException)
        {
            if (activeTab == tab)
            {
                ShowTransientStatus(BrowserProcessFailurePolicy.FormatRecoveryFailedStatus(processFailedKind));
            }
        }
        catch (InvalidOperationException)
        {
            if (activeTab == tab)
            {
                ShowTransientStatus(BrowserProcessFailurePolicy.FormatRecoveryFailedStatus(processFailedKind));
            }
        }
    }

    private void HandleNavigationStarting(BrowserTab tab, CoreWebView2NavigationStartingEventArgs args)
    {
        if (tab.IsShowingStartPage || tab.RendererPresentation is not null)
        {
            args.Cancel = true;
            return;
        }

        // NavigateToString surfaces app-generated documents as
        // data:text/html navigations that the address allow-list would
        // cancel; the tab-scoped flag lets exactly one such navigation
        // through and is consumed by whichever navigation arrives first.
        var isGeneratedDocument = tab.HasPendingGeneratedDocument
            && NavigationPolicy.IsGeneratedDocumentUri(args.Uri);
        tab.HasPendingGeneratedDocument = false;

        if (!isGeneratedDocument && tab.PendingRealmAddress is not null)
        {
            args.Cancel = true;
            return;
        }

        if (!isGeneratedDocument && NavigationPolicy.TryGetSystemPageAddress(args.Uri, out var systemAddress))
        {
            args.Cancel = true;
            BeginInvoke(() =>
            {
                if (tabs.Contains(tab) && tab.RendererPresentation is null)
                    NavigateSystemDocument(tab, systemAddress);
            });
            return;
        }

        if (!isGeneratedDocument && !NavigationPolicy.IsAllowedNavigationAddress(args.Uri))
        {
            args.Cancel = true;
            tab.IsLoading = false;
            if (activeTab == tab)
            {
                if (!externalProtocolManager.HandleExternalProtocol(args.Uri))
                {
                    ShowTransientStatus(BrowserStrings.Get("status.navigationBlocked"));
                }
            }

            SyncActiveTabUi();
            SyncTabStrip();
            return;
        }

        tab.IsLoading = true;
        tab.WebNavigationId = args.NavigationId;
        if (!isGeneratedDocument
            && !string.Equals(args.Uri, "about:blank", StringComparison.OrdinalIgnoreCase))
        {
            // Generated documents keep their virtual address (e.g.
            // a Realm error page); real navigations adopt the target URI.
            tab.Address = args.Uri;
            tab.IsShowingErrorPage = false;
            tab.ActrOpenError = null;
        }

        if (activeTab == tab)
        {
            // Navigation is one of the three pinned-status dismissal
            // triggers (Escape, click, navigation).
            statusOverlay.HidePinnedStatus();
        }

        SyncActiveTabUi();
        SyncTabStrip();
    }

    /// <summary>
    /// Transient status: hover link targets, ephemeral confirmations.
    /// Auto-hides after a few seconds (Chrome status-bubble behavior).
    /// </summary>
    private void ShowTransientStatus(string status)
    {
        statusOverlay.ShowStatus(status, BrowserStatusKind.Transient);
    }

    /// <summary>
    /// Pinned status: user-invoked results (e.g. the sync status report)
    /// persist until Escape, a click on the overlay, or the next
    /// navigation — a requested status must not vanish unread.
    /// </summary>
    private void ShowPinnedStatus(string status)
    {
        statusOverlay.ShowStatus(status, BrowserStatusKind.Pinned);
    }

    private void SyncStatusBarText(BrowserTab tab)
    {
        if (activeTab != tab || tab.IsNavigating || tab.LibraryContent is not null)
        {
            return;
        }

        ShowTransientStatus(tab.WebView.CoreWebView2?.StatusBarText ?? string.Empty);
    }

    private async Task<BrowserTab> CreateTabAsync(string? initialAddress, TabActivation activation = TabActivation.Select)
    {
        var tab = AddTab(initialAddress);
        if (activation == TabActivation.Background)
            SyncTabStrip();
        else
            SelectTab(tab, activation);
        await InitializeTabAsync(tab, recordActrVisit: true);
        return tab;
    }

    private BrowserTab AddTab(string? initialAddress, Guid? tabId = null)
    {
        var tab = new BrowserTab(tabId)
        {
            InitialAddress = initialAddress,
            IsShowingStartPage = string.IsNullOrWhiteSpace(initialAddress) || NavigationPolicy.IsHomeAddress(initialAddress),
        };
        if (initialAddress is not null && NavigationPolicy.TryGetSystemPageAddress(initialAddress, out var systemAddress))
            tab.Address = systemAddress;
        else if (Uri.TryCreate(initialAddress, UriKind.Absolute, out var uri)
            && uri.Scheme is "http" or "https" && NavigationPolicy.IsAllowedNavigationUri(uri))
            tab.Address = uri.AbsoluteUri;

        tabs.Add(tab);
        tab.WebView.Hide();
        webViewHost.Controls.Add(tab.WebView);
        return tab;
    }

    private async Task InitializeTabAsync(BrowserTab tab, bool recordActrVisit)
    {
        var view = tab.WebView;
        var startingEngine = true;
        HostMessageBridge bridge;
        try
        {
            var environment = await GetWebViewEnvironmentAsync();
            startingEngine = false;
            if (!tabs.Contains(tab))
                return;
            await view.EnsureCoreWebView2Async(environment);
            if (!tabs.Contains(tab))
                return;
            ConfigureWebView(view.CoreWebView2);
            ApplyWebViewColorScheme(tab, BrowserThemeManager.Instance.Current);
            bridge = new HostMessageBridge(tab.Id, view.CoreWebView2, CreateHostBridgeActions());
        }
        catch (Exception error) when (IsInitializationFailure(error))
        {
            ShowTabInitializationError(tab, error, recordActrVisit, startingEngine);
            return;
        }
        await AttachTabBridgeAsync(tab, bridge, recordActrVisit);
    }

    private static bool IsInitializationFailure(Exception error) =>
        error is WebView2RuntimeNotFoundException or COMException or InvalidOperationException
            or ArgumentException or IOException or UnauthorizedAccessException or OperationCanceledException;

    private async Task AttachTabBridgeAsync(BrowserTab tab, HostMessageBridge bridge, bool recordActrVisit)
    {
        var view = tab.WebView;
        try
        {
            await bridge.AttachAsync();
            if (!tabs.Contains(tab))
                return;
            WireWebViewEvents(tab, view.CoreWebView2);
            tab.HostMessageBridge = bridge;
        }
        catch (Exception error) when (IsInitializationFailure(error))
        {
            ShowTabInitializationError(tab, error, recordActrVisit, startingEngine: false);
            return;
        }

        var initialAddress = tab.InitialAddress;
        tab.InitialAddress = null;
        if (!tab.IsShowingStartPage)
            NavigateInitialDocument(tab, initialAddress, recordActrVisit);
        SyncTabStrip();
    }

    private void ShowTabInitializationError(BrowserTab tab, Exception error, bool recordActrVisit, bool startingEngine)
    {
        if (!tabs.Contains(tab))
            return;

        var engineError = error switch
        {
            WebView2RuntimeNotFoundException => BrowserStrings.Get("error.webViewRuntime"),
            IOException or UnauthorizedAccessException when startingEngine => BrowserStrings.Get("error.webViewProfile"),
            _ when startingEngine => BrowserStrings.Get("error.webViewEngine"),
            _ => null,
        };
        Trace.TraceError("Could not initialize {0} for tab {1} ({2}, 0x{3:X8}).",
            engineError is null ? "view" : "WebView2 engine", tab.Id, error.GetType().Name, error.HResult);
        tab.PendingRealmInput = null;
        tab.FailInitialization(engineError ?? BrowserStrings.Get("tab.initializationFailed"),
            engineError is null ? () => RetryTabInitialization(tab, recordActrVisit) : null);
        if (engineError is not null && activeTab?.IsShowingStartPage == true)
            ShowPinnedStatus(engineError);
        webViewHost.Controls.Add(tab.WebView);
        if (activeTab == tab && !tab.IsShowingStartPage && tab.RendererPresentation is null)
            ShowTabWebView(tab);
        SyncActiveTabUi();
        SyncTabStrip();
    }

    private void RetryTabInitialization(BrowserTab tab, bool recordActrVisit)
    {
        if (tab.InitializationError is null || !tabs.Contains(tab))
            return;
        tab.BeginRetry();
        _ = InitializeTabAsync(tab, recordActrVisit);
    }

    private async Task<CoreWebView2Environment> GetWebViewEnvironmentAsync()
    {
        if (webViewEnvironment is not null)
        {
            return webViewEnvironment;
        }

        webViewEnvironment = await CoreWebView2Environment.CreateAsync(
            userDataFolder: BrowserProfilePolicy.EnsureUserDataFolder(userDataFolder));
        return webViewEnvironment;
    }

    private async Task OpenNewWindowRequestAsync(string requestedAddress, TabActivation activation)
    {
        if (string.IsNullOrWhiteSpace(requestedAddress))
        {
            await CreateTabAsync(null, activation);
            return;
        }

        if (!NavigationPolicy.TryNormalizeAddress(requestedAddress, out var normalizedAddress))
        {
            ShowTransientStatus(BrowserStrings.Get("status.newWindowBlocked"));
            return;
        }

        await CreateTabAsync(normalizedAddress, activation);
    }

    private async Task RestoreInitialTabsAsync()
    {
        var requested = startupOptions.InitialAddresses.Where(address => !string.IsNullOrWhiteSpace(address)).ToArray();
        if (requested.Length > 0)
        {
            await OpenInitialTabsAsync(requested.Select(address => AddTab(address)).ToArray(), 0, recordActrVisit: true);
            return;
        }
        if (!string.IsNullOrWhiteSpace(startupOptions.InitialUrl))
        {
            await CreateTabAsync(startupOptions.InitialUrl);
            return;
        }

        var snapshot = shouldRestoreSession && startupSettingsSnapshot.RestorePreviousSession ? sessionStore.Load() : null;
        if (snapshot is null || snapshot.Tabs.Count == 0)
        {
            await CreateTabAsync(null);
            return;
        }

        var restored = new List<BrowserTab>();
        foreach (var saved in snapshot.Tabs)
        {
            var tab = AddTab(saved.Address, Guid.TryParse(saved.Id, out var id) ? id : null);
            if (!tab.IsShowingStartPage)
                tab.Title = saved.Title;
            restored.Add(tab);
        }
        await OpenInitialTabsAsync(restored, Math.Clamp(snapshot.ActiveTabIndex, 0, restored.Count - 1), recordActrVisit: false);
    }

    private async Task OpenInitialTabsAsync(IReadOnlyList<BrowserTab> initial, int index, bool recordActrVisit)
    {
        // Select once, before yielding. Loading the rest must never undo a later user selection.
        var selected = initial[index];
        SelectTab(selected, TabActivation.Select);
        await InitializeTabAsync(selected, recordActrVisit);
        foreach (var tab in initial)
        {
            if (tab != selected && tabs.Contains(tab))
                await InitializeTabAsync(tab, recordActrVisit);
        }
    }

    private void RequestNewTab()
    {
        DismissOverview();
        _ = CreateTabAsync(null, activation: TabActivation.NewBlank);
    }

    private void RequestCloseActiveTab()
    {
        if (activeTab is not null)
        {
            _ = CloseTabAsync(activeTab.Id);
        }
    }

    private void RequestNewWindow(string? initialUrl = null)
    {
        if (NewWindowRequested is null)
        {
            RequestNewTab();
            ShowTransientStatus(BrowserStrings.Get("status.newWindowUnavailable"));
            return;
        }

        NewWindowRequested.Invoke(this, new BrowserNewWindowRequestedEventArgs(initialUrl));
    }

    private void RequestNewPrivateWindow(string? initialUrl = null)
    {
        if (NewPrivateWindowRequested is null)
        {
            ShowTransientStatus(BrowserStrings.Get("status.privateWindowUnavailable"));
            return;
        }

        NewPrivateWindowRequested.Invoke(this, new BrowserNewWindowRequestedEventArgs(initialUrl));
    }

    private void ReopenClosedTab()
    {
        var snapshot = closedTabs.Pop();
        if (snapshot is null)
        {
            SyncActiveTabUi();
            return;
        }

        _ = ReopenClosedTabAsync(snapshot);
    }

    private async Task ReopenClosedTabAsync(BrowserSessionTabSnapshot snapshot)
    {
        var tab = await CreateTabAsync(snapshot.Address);
        if (!tab.IsShowingStartPage)
            tab.Title = snapshot.Title;
        SyncActiveTabUi();
        SyncTabStrip();
    }

    private void DuplicateActiveTab()
    {
        if (activeTab is null)
        {
            SyncActiveTabUi();
            return;
        }

        var snapshot = new BrowserSessionTabSnapshot(activeTab.DisplayTitle, activeTab.Address);
        _ = DuplicateActiveTabAsync(snapshot);
    }

    private async Task DuplicateActiveTabAsync(BrowserSessionTabSnapshot snapshot)
    {
        var tab = await CreateTabAsync(snapshot.Address);
        if (!tab.IsShowingStartPage)
            tab.Title = snapshot.Title;
        ShowTransientStatus(BrowserStrings.Get("status.tabDuplicated"));
        SyncActiveTabUi();
        SyncTabStrip();
    }

    private bool TryHandleTabShortcut(Keys keyData)
    {
        var modifiers = keyData & Keys.Modifiers;
        var keyCode = keyData & Keys.KeyCode;

        if (modifiers == (Keys.Control | Keys.Shift) && keyCode == Keys.Tab)
        {
            ActivatePreviousTab();
            return true;
        }

        if (modifiers != Keys.Control)
        {
            return false;
        }

        if (keyCode == Keys.Tab || keyCode == Keys.PageDown)
        {
            ActivateNextTab();
            return true;
        }

        if (keyCode == Keys.PageUp)
        {
            ActivatePreviousTab();
            return true;
        }

        if (TryResolveTabShortcutIndex(keyCode, out var shortcutIndex))
        {
            ActivateTabShortcutIndex(shortcutIndex);
            return true;
        }

        return false;
    }

    private static bool TryResolveTabShortcutIndex(Keys keyCode, out int shortcutIndex)
    {
        shortcutIndex = keyCode switch
        {
            Keys.D1 or Keys.NumPad1 => 0,
            Keys.D2 or Keys.NumPad2 => 1,
            Keys.D3 or Keys.NumPad3 => 2,
            Keys.D4 or Keys.NumPad4 => 3,
            Keys.D5 or Keys.NumPad5 => 4,
            Keys.D6 or Keys.NumPad6 => 5,
            Keys.D7 or Keys.NumPad7 => 6,
            Keys.D8 or Keys.NumPad8 => 7,
            Keys.D9 or Keys.NumPad9 => 8,
            _ => -1,
        };
        return shortcutIndex >= 0;
    }

    private void ActivateTabShortcutIndex(int shortcutIndex)
    {
        if (tabs.Count == 0)
        {
            return;
        }

        var tabIndex = shortcutIndex == 8 ? tabs.Count - 1 : shortcutIndex;
        ActivateTabAtIndex(tabIndex);
    }

    private void ActivateNextTab()
    {
        if (tabs.Count <= 1)
        {
            return;
        }

        var activeIndex = activeTab is null ? -1 : tabs.IndexOf(activeTab);
        ActivateTabAtIndex(activeIndex < 0 ? 0 : (activeIndex + 1) % tabs.Count);
    }

    private void ActivatePreviousTab()
    {
        if (tabs.Count <= 1)
        {
            return;
        }

        var activeIndex = activeTab is null ? 0 : tabs.IndexOf(activeTab);
        ActivateTabAtIndex(activeIndex <= 0 ? tabs.Count - 1 : activeIndex - 1);
    }

    private void ActivateTabAtIndex(int tabIndex)
    {
        if (tabIndex < 0 || tabIndex >= tabs.Count)
        {
            return;
        }

        SelectTabFromStrip(tabs[tabIndex].Id);
    }

    private async Task CloseTabAsync(Guid tabId)
    {
        var tabIndex = tabs.FindIndex(tab => tab.Id == tabId);
        if (tabIndex < 0)
        {
            return;
        }

        var tab = tabs[tabIndex];
        closedTabs.Push(new BrowserSessionTabSnapshot(tab.DisplayTitle, tab.Address));
        var wasActive = activeTab == tab;
        if (wasActive)
        {
            isPageFullScreen = false;
            ApplyFullScreenState();
        }

        tabs.RemoveAt(tabIndex);
        CancelSnapshotCapture(tab);

        if (wasActive)
        {
            ReleaseSurfaceFocus(webViewHost);
            activeTab = null;
        }
        webViewHost.Controls.Remove(tab.WebView);

        // Drop the closing tab (and its favicon image, disposed just below)
        // from the strip before the resources go away.
        SyncTabStrip();
        tab.Dispose();

        if (tabs.Count == 0)
        {
            await CreateTabAsync(null, TabActivation.NewBlank);
            return;
        }

        if (wasActive)
        {
            var nextIndex = Math.Min(tabIndex, tabs.Count - 1);
            ActivateTab(tabs[nextIndex].Id);
        }
        else
        {
            SyncActiveTabUi();
            SyncTabStrip();
        }
    }

    private void ActivateTab(Guid tabId)
    {
        var tab = tabs.FirstOrDefault(candidate => candidate.Id == tabId);
        if (tab is null)
        {
            return;
        }

        SelectTab(tab, TabActivation.Select);
    }

    private void SelectTab(BrowserTab tab, TabActivation activation)
    {
        if (activeTab != tab)
            SwitchTabContent(tab);

        SyncActiveTabUi();
        SyncFullScreenState(tab);
        SyncTabStrip();
        DirectFocus(BrowserFocusPolicy.OnActivation(activation, overviewPanel.Visible, CanDirectFocus));
    }

    private void SwitchTabContent(BrowserTab tab)
    {
        ReleaseSurfaceFocus(webViewHost);
        WebView2? previousWebView = null;
        // RNW can capture hidden visuals. Let the switch finish before requesting a frame.
        if (activeTab is BrowserTab outgoingTab)
        {
            if (outgoingTab.RendererPresentation is not null)
                ScheduleSnapshotCapture(outgoingTab, 250);
            if (outgoingTab.ActrContent is { } actr)
                actr.SetActive(false);
            else if (outgoingTab.LibraryContent is { } outgoingLibrary)
                outgoingLibrary.Presentation.SetActive(false);
            else if (!outgoingTab.IsShowingStartPage)
            {
                // Keep the host covered during switches between initialized web tabs.
                if (!tab.IsShowingStartPage && tab.RendererPresentation is null && tab.WebView.CoreWebView2 is not null)
                    previousWebView = outgoingTab.WebView;
                else
                    outgoingTab.WebView.Hide();
            }
        }

        startPage.Hide();
        if (tab.IsShowingStartPage)
        {
            ShowStartPage();
            // macOS captures the Start Page once when a native tab first gains
            // focus, then shares that image across every start-page tab.
            if (startPageSnapshot is null)
            {
                ScheduleStartPageSnapshot();
            }
        }
        else if (tab.RendererPresentation is { } renderer)
        {
            DismissFindBar();
            renderer.Content.BringToFront();
            renderer.SetActive(true);
        }
        else
        {
            ShowTabWebView(tab);
            previousWebView?.Hide();
        }
        activeTab = tab;
        if (tab.LibraryContent is { IsReady: true } library)
            _ = RefreshLibraryAsync(tab, library);
    }

    private void NavigateInitialDocument(BrowserTab tab, string? initialAddress, bool recordActrVisit)
    {
        if (initialAddress is not null && ActrAddressInput.IsActrInput(initialAddress))
        {
            _ = DiscoverRealmAsync(tab, initialAddress, recordActrVisit);
            return;
        }
        if (TryGetActrFile(initialAddress, out var package))
        {
            _ = VerifyLocalActrPackageAsync(package, tab, recordVisit: recordActrVisit);
            return;
        }
        if (initialAddress is not null && NavigationPolicy.TryGetSystemPageAddress(initialAddress, out var systemAddress))
        {
            NavigateSystemDocument(tab, systemAddress);
            return;
        }

        if (!string.IsNullOrWhiteSpace(initialAddress)
            && NavigationPolicy.TryNormalizeAddress(initialAddress, out var normalizedAddress))
        {
            tab.Address = normalizedAddress;
            tab.IsShowingErrorPage = false;
            tab.WebView.CoreWebView2.Navigate(normalizedAddress);
            return;
        }

        NavigateHomeDocument(tab);
    }

    private void NavigateHomeDocument()
    {
        if (activeTab is not null)
        {
            NavigateHomeDocument(activeTab);
        }
    }

    /// <summary>
    /// Single entry point for app-generated documents (internal pages,
    /// error pages): marks the pending generated navigation that
    /// HandleNavigationStarting consumes, then hands the HTML to
    /// WebView2. Never call NavigateToString directly.
    /// </summary>
    private void NavigateGeneratedDocument(BrowserTab tab, string html)
    {
        ShowWebContent(tab);
        tab.HasPendingGeneratedDocument = true;
        tab.WebView.NavigateToString(html);
    }

    private void NavigateHomeDocument(BrowserTab tab)
    {
        var transferFocus = ContentHasFocus(tab);
        var wasLoading = tab.IsLoading;
        tab.IsShowingStartPage = true;
        tab.CancelRealmNavigation();
        tab.InitialAddress = null;
        tab.CloseLibrary();
        CloseActrContent(tab);
        tab.WebNavigationId = null;
        tab.HasPendingGeneratedDocument = false;
        tab.IsLoading = false;
        if (wasLoading)
            tab.WebView.CoreWebView2?.Stop();
        tab.Address = NavigationPolicy.HomeAddress;
        tab.Title = BrowserStartPagePolicy.Title;
        tab.IsShowingErrorPage = false;
        tab.ActrOpenError = null;
        tab.Favicon = null;
        tab.Snapshot = null;
        tab.WebView.Hide();
        if (activeTab == tab)
        {
            ShowStartPage();
            if (transferFocus)
                DirectFocus(BrowserFocusTarget.Content);
        }
        SyncActiveTabUi();
        SyncTabStrip();
    }

    private void ShowStartPage()
    {
        bookmarkSnapshot = bookmarkStore.Load();
        var recent = isPrivateWindow ? [] : historyStore.Load().Items;
        startPage.SetContent(BrowserStartPagePolicy.Create(bookmarkSnapshot.Items, recent));
        startPage.BringToFront();
        startPage.Show();
    }

    private void OpenStartPageAddress(string address)
    {
        if (activeTab is not { IsShowingStartPage: true } tab)
            return;

        if (TryNavigateTabAddress(tab, address, out var error))
            DirectFocus(BrowserFocusTarget.Content);
        else
            ShowTransientStatus(error ?? BrowserStrings.Get("status.addressInvalid"));
    }

    private async Task OpenStartPageAddressInNewTabGroupAsync(string address)
    {
        var created = await CreateTabAsync(address);
        if (!tabs.Contains(created))
            return;
        var group = new BrowserTabGroup(name: "", color: BrowserTabGroupColor.Blue);
        tabGroups.Add(group);
        created.GroupId = group.Id;
        NormalizeGroupContiguity();
        SyncTabStrip();
        if (activeTab == created)
            toolbar.TabStrip.RevealActiveTab();
    }

    private async Task OpenStartPageAddressInTabGroupAsync(string address, Guid groupId)
    {
        var group = tabGroups.FirstOrDefault(g => g.Id == groupId);
        if (group is null)
            return;
        group.IsCollapsed = false;
        var created = await CreateTabAsync(address);
        if (!tabs.Contains(created) || tabGroups.All(g => g.Id != groupId))
            return;
        created.GroupId = groupId;
        NormalizeGroupContiguity();
        SyncTabStrip();
        if (activeTab == created)
            toolbar.TabStrip.RevealActiveTab();
    }

    private void DeleteStartPageItem(string address, bool isFavorite)
    {
        var changed = isFavorite
            ? bookmarkStore.RemoveAddress(address)
            : historyStore.RemoveAddress(address);
        if (changed)
        {
            if (activeTab?.IsShowingStartPage == true)
                ShowStartPage();
            ScheduleBrowserDataSyncAfterLocalChange();
        }
    }

    private async Task OpenLibraryTabAsync(string address)
    {
        DismissOverview();
        var existing = tabs.FirstOrDefault(tab => tab.Address == address && tab.PendingRealmAddress is null);
        if (existing is null)
        {
            await CreateTabAsync(address);
        }
        else
        {
            ActivateTab(existing.Id);
        }
    }

    private void NavigateSystemDocument(BrowserTab tab, string address)
    {
        if (NavigationPolicy.TryGetDiscoveryAddress(address, out var source))
            _ = OpenActrDiscoveryAsync(tab, address, source);
        else
            NavigateLibraryTab(tab, address);
    }

    private void NavigateBack()
    {
        if (activeTab is { IsShowingStartPage: false } tab && tab.WebView.CoreWebView2?.CanGoBack == true)
            tab.WebView.CoreWebView2.GoBack();
    }

    private void NavigateForward()
    {
        if (activeTab is { IsShowingStartPage: false } tab && tab.WebView.CoreWebView2?.CanGoForward == true)
            tab.WebView.CoreWebView2.GoForward();
    }

    private bool TryReloadRealm(BrowserTab tab)
    {
        if (tab.PendingRealmInput is { } pending)
        {
            NavigateAddress(pending.ReloadInput, recordActrVisit: pending.RecordVisit);
            return true;
        }
        var address = tab.PendingDiscoveryAddress ?? tab.Address;
        if (NavigationPolicy.TryGetDiscoveryAddress(address, out var source))
        {
            _ = OpenActrDiscoveryAsync(tab, address, source);
            return true;
        }
        if (!ActrAddressInput.IsActrInput(address))
            return false;

        NavigateAddress(address, recordActrVisit: tab.ActrContent is null);
        return true;
    }

    private void ReloadActiveTab()
    {
        if (activeTab is { CanRetryInitialization: true } failed)
        {
            RetryTabInitialization(failed, recordActrVisit: false);
            return;
        }
        if (activeTab is { } target && TryReloadRealm(target))
            return;
        if (activeTab?.ActrContent is { Package: { } launch } actr)
        {
            if (TryGetActrFile(actr.Address, out _))
                _ = VerifyLocalActrPackageAsync(launch.ArchivePath, activeTab, actr.Address,
                    launch.Digest, recordVisit: false);
            return;
        }
        if (activeTab is { IsShowingStartPage: true } home)
        {
            NavigateHomeDocument(home);
            return;
        }
        if (activeTab?.WebView.CoreWebView2 is not { } core)
            return;

        if (NavigationPolicy.TryGetLibraryAddress(activeTab.Address, out var libraryAddress))
        {
            NavigateLibraryTab(activeTab, libraryAddress);
            return;
        }

        if (activeTab.IsShowingErrorPage && TryGetActrFile(activeTab.Address, out var package))
        {
            _ = VerifyLocalActrPackageAsync(package, activeTab);
            return;
        }

        if (activeTab.IsShowingErrorPage
            && NavigationPolicy.TryNormalizeAddress(activeTab.Address, out var retryAddress))
        {
            activeTab.Address = retryAddress;
            activeTab.IsShowingErrorPage = false;
            activeTab.WebView.CoreWebView2.Navigate(retryAddress);
            SyncActiveTabUi();
            SyncTabStrip();
            return;
        }

        if (activeTab.ActrOpenError is null)
            ReloadWebPage(core, activeTab.IsLoading, activeTab.Address);
    }

    private static void ReloadWebPage(CoreWebView2 core, bool isLoading, string targetAddress)
    {
        // Before commit, Reload targets the outgoing page and Navigate alone can coalesce with the pending request.
        if (BrowserPageActionPolicy.ShouldRestartNavigation(isLoading, targetAddress, core.Source))
        {
            core.Stop();
            core.Navigate(targetAddress);
            return;
        }
        core.Reload();
    }

    private void StopLoadingActiveTab()
    {
        if (activeTab is { PendingRealmAddress: not null } realmTab)
        {
            realmTab.CancelRealmNavigation();
            SyncActiveTabUi();
            SyncTabStrip();
            return;
        }
        if (activeTab?.WebView.CoreWebView2 is null || !activeTab.IsLoading)
        {
            return;
        }

        activeTab.WebView.CoreWebView2.Stop();
        activeTab.IsLoading = false;
        SyncActiveTabUi();
        SyncTabStrip();
    }

    private void OpenDeveloperTools()
    {
        activeTab?.WebView.CoreWebView2?.OpenDevToolsWindow();
    }

    private void OpenDownloadsFolder()
    {
        var downloadsDirectory = BrowserDownloadPolicy.GetDefaultDownloadsDirectory();
        if (string.IsNullOrWhiteSpace(downloadsDirectory))
        {
            ShowTransientStatus(BrowserDownloadPolicy.OpenDownloadsFolderFailedStatus);
            return;
        }

        try
        {
            Process.Start(new ProcessStartInfo(downloadsDirectory)
            {
                UseShellExecute = true,
            });
            ShowTransientStatus(BrowserDownloadPolicy.OpenDownloadsFolderStatus);
        }
        catch (ArgumentException)
        {
            ShowTransientStatus(BrowserDownloadPolicy.OpenDownloadsFolderFailedStatus);
        }
        catch (InvalidOperationException)
        {
            ShowTransientStatus(BrowserDownloadPolicy.OpenDownloadsFolderFailedStatus);
        }
        catch (Win32Exception)
        {
            ShowTransientStatus(BrowserDownloadPolicy.OpenDownloadsFolderFailedStatus);
        }
    }

    private void ToggleContentBlocking()
    {
        contentBlockingEnabled = !contentBlockingEnabled;
        appMenu.SetContentBlockingEnabled(contentBlockingEnabled);
        PersistContentBlockingSettings();
        ShowTransientStatus(BrowserContentBlockingPolicy.FormatToggleStatus(contentBlockingEnabled));
    }

    private void PersistContentBlockingSettings()
    {
        try
        {
            contentBlockingStore.Save(contentBlockingStore.CreateSnapshot(contentBlockingEnabled));
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    private async Task SyncBrowserDataNowAsync()
    {
        // User-invoked sync: the outcome is pinned so it cannot vanish
        // unread; Escape, a click on it or the next navigation dismisses it.
        ShowTransientStatus(BrowserSyncStatusPolicy.SyncingStatus);
        try
        {
            await browserSyncScheduler.RunNowAsync();
            ShowPinnedStatus(BrowserSyncStatusPolicy.FormatStatusJson(ReadBrowserSyncStatusJson()));
        }
        catch (Exception error)
        {
            ShowPinnedStatus(BrowserSyncStatusPolicy.FailedStatus);
            MessageBox.Show(
                this,
                FormatBrowserSyncError(error),
                BrowserStrings.Get("dialog.syncSettings.title"),
                MessageBoxButtons.OK,
                MessageBoxIcon.Warning);
        }
    }

    private void ConfigureBrowserSyncConnection()
    {
        // Product surface: the provider settings dialog. The endpoint-token
        // dialog is development-only and opens solely from the settings
        // dialog's advanced reference-server link.
        using var dialog = new BrowserSyncSettingsDialog(
            browserSyncProviderSettingsStore,
            browserSyncCredentialStore,
            ReadBrowserSyncStatusJson,
            () => browserSyncCoordinator.LastProviderRoundDiagnosticsJson,
            SyncBrowserDataNowAsync,
            ScheduleBrowserDataSyncAfterConnectionChange,
            CancelPendingBrowserSync,
            ConfigureReferenceServerConnection);
        dialog.ShowDialog(this);
    }

    // Development-only reference path: the endpoint-token dialog keeps the
    // HTTP transport/cycle-request-plan contract executable against the
    // reference sync server. It lost its direct menu entry; the provider
    // settings dialog's advanced link is the only way in.
    private void ConfigureReferenceServerConnection(IWin32Window owner)
    {
        using var dialog = new BrowserSyncConnectionDialog(browserSyncCredentialStore.Load());
        if (dialog.ShowDialog(owner) != DialogResult.OK)
        {
            return;
        }

        if (dialog.ShouldClear)
        {
            browserSyncCredentialStore.ClearSession(dialog.Environment);
            browserSyncScheduler.CancelPendingSync();
            // A status report the user asked for by clearing credentials:
            // pinned, like the syncStatus command result.
            ShowPinnedStatus(BrowserSyncStatusPolicy.FormatStatusJson(ReadBrowserSyncStatusJson()));
            return;
        }

        browserSyncCredentialStore.SaveSession(
            dialog.Environment,
            dialog.AccessToken,
            dialog.BaseUrl);
        ScheduleBrowserDataSyncAfterConnectionChange();
        ShowTransientStatus(BrowserStrings.Get("status.syncCredentialsUpdated"));
    }

    private async Task ExportLogsAsync()
    {
        using var dialog = new SaveFileDialog { FileName = "Actrium-errors.jsonl", DefaultExt = "jsonl" };
        if (dialog.ShowDialog(this) != DialogResult.OK) return;
        try
        {
            await DiagnosticLog.ExportAsync(dialog.FileName);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.exportLogsFailed"));
        }
    }

    private void ShowBrowserSyncStatus()
    {
        // Pinned overlay instead of a modal box: the user-requested status
        // stays readable until Escape, a click on it, or the next
        // navigation, without blocking the window.
        ShowPinnedStatus(BrowserSyncStatusPolicy.FormatStatusJson(ReadBrowserSyncStatusJson()));
    }

    // Runs after either connection surface changes what sync runs against —
    // a provider folder accepted in the settings dialog or an endpoint
    // session saved in the development dialog.
    private void ScheduleBrowserDataSyncAfterConnectionChange()
    {
        try
        {
            browserSyncScheduler.ScheduleAfterLocalChange(TimeSpan.Zero);
        }
        catch (ObjectDisposedException)
        {
        }
        catch (InvalidOperationException)
        {
            ShowTransientStatus(BrowserSyncStatusPolicy.FailedStatus);
        }
    }

    private void CancelPendingBrowserSync()
    {
        try
        {
            browserSyncScheduler.CancelPendingSync();
        }
        catch (ObjectDisposedException)
        {
        }
    }

    private void ScheduleBrowserDataSyncAfterLocalChange()
    {
        try
        {
            browserSyncScheduler.ScheduleAfterLocalChange();
        }
        catch (ObjectDisposedException)
        {
        }
        catch (InvalidOperationException)
        {
            ShowTransientStatus(BrowserSyncStatusPolicy.FailedStatus);
        }
    }

    private string? ReadBrowserSyncStatusJson()
    {
        try
        {
            return browserSyncScheduler.StatusJson;
        }
        catch (ObjectDisposedException)
        {
            return null;
        }
        catch (InvalidOperationException)
        {
            return null;
        }
        catch (JsonException)
        {
            return null;
        }
    }

    private static string FormatBrowserSyncError(Exception error)
    {
        var message = string.IsNullOrWhiteSpace(error.Message)
            ? error.GetType().Name
            : error.Message;
        return BrowserStrings.Format("dialog.sync.errorFormat", BrowserSyncStatusPolicy.FailedStatus, message);
    }

    private void SetSearchEngine(string engineId)
    {
        try
        {
            searchSettingsSnapshot = searchSettingsStore.CreateSnapshot(engineId);
            searchSettingsStore.Save(searchSettingsSnapshot);
            appMenu.SetSearchEngine(searchSettingsSnapshot.SearchEngineId);
            BrowserSearchEnginePolicy.TryGetEngine(searchSettingsSnapshot.SearchEngineId, out var engine);
            ShowTransientStatus(BrowserStrings.Format("status.searchEngineChanged", engine.DisplayName));
        }
        catch (IOException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.searchEngineUpdateFailed"));
        }
        catch (UnauthorizedAccessException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.searchEngineUpdateFailed"));
        }
    }

    private void SetRestorePreviousSession(bool restorePreviousSession)
    {
        try
        {
            startupSettingsSnapshot = startupSettingsStore.CreateSnapshot(restorePreviousSession);
            startupSettingsStore.Save(startupSettingsSnapshot);
            appMenu.SetRestorePreviousSession(startupSettingsSnapshot.RestorePreviousSession);
            ShowTransientStatus(BrowserStrings.Get(
                startupSettingsSnapshot.RestorePreviousSession
                    ? "status.startupRestoresSession"
                    : "status.startupOpensHome"));
        }
        catch (IOException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.startupSettingUpdateFailed"));
        }
        catch (UnauthorizedAccessException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.startupSettingUpdateFailed"));
        }
    }

    private void OpenLastDownload()
    {
        if (!TryGetLastCompletedDownloadPath(out var filePath))
        {
            return;
        }

        try
        {
            Process.Start(new ProcessStartInfo(filePath)
            {
                UseShellExecute = true,
            });
            ShowTransientStatus(BrowserDownloadPolicy.OpenedLastDownloadStatus);
        }
        catch (ArgumentException)
        {
            ShowTransientStatus(BrowserDownloadPolicy.OpenLastDownloadFailedStatus);
        }
        catch (InvalidOperationException)
        {
            ShowTransientStatus(BrowserDownloadPolicy.OpenLastDownloadFailedStatus);
        }
        catch (Win32Exception)
        {
            ShowTransientStatus(BrowserDownloadPolicy.OpenLastDownloadFailedStatus);
        }
    }

    private void RevealLastDownloadInFolder()
    {
        if (!TryGetLastCompletedDownloadPath(out var filePath))
        {
            return;
        }

        try
        {
            Process.Start(new ProcessStartInfo(
                "explorer.exe",
                BrowserDownloadPolicy.BuildExplorerSelectArguments(filePath))
            {
                UseShellExecute = true,
            });
            ShowTransientStatus(BrowserDownloadPolicy.RevealedLastDownloadStatus);
        }
        catch (ArgumentException)
        {
            ShowTransientStatus(BrowserDownloadPolicy.RevealLastDownloadFailedStatus);
        }
        catch (InvalidOperationException)
        {
            ShowTransientStatus(BrowserDownloadPolicy.RevealLastDownloadFailedStatus);
        }
        catch (Win32Exception)
        {
            ShowTransientStatus(BrowserDownloadPolicy.RevealLastDownloadFailedStatus);
        }
    }

    private bool TryGetLastCompletedDownloadPath(out string filePath)
    {
        if (BrowserDownloadPolicy.TryGetAvailableDownloadFile(
            lastCompletedDownloadPath,
            File.Exists,
            out filePath))
        {
            return true;
        }

        ShowTransientStatus(BrowserDownloadPolicy.FormatUnavailableDownloadStatus(lastCompletedDownloadPath));
        return false;
    }

    private void SetLastCompletedDownload(string filePath)
    {
        lastCompletedDownloadPath = filePath;
        SyncActiveTabUi();
    }

    private void CopyActivePageAddress()
    {
        if (!BrowserPageActionPolicy.TryGetCopyableAddress(activeTab?.Address, out var address))
        {
            ShowTransientStatus(BrowserPageActionPolicy.NoCopyableAddressStatus);
            return;
        }

        try
        {
            Clipboard.SetText(address);
            ShowTransientStatus(BrowserPageActionPolicy.CopiedAddressStatus);
        }
        catch (ExternalException)
        {
            ShowTransientStatus(BrowserPageActionPolicy.NoCopyableAddressStatus);
        }
    }

    private void OpenActivePageInDefaultBrowser()
    {
        if (!BrowserPageActionPolicy.TryGetExternalAddress(activeTab?.Address, out var address))
        {
            ShowTransientStatus(BrowserPageActionPolicy.NoExternalAddressStatus);
            return;
        }

        try
        {
            Process.Start(new ProcessStartInfo(address)
            {
                UseShellExecute = true,
            });
            ShowTransientStatus(BrowserPageActionPolicy.OpenedExternalStatus);
        }
        catch (ArgumentException)
        {
            ShowTransientStatus(BrowserPageActionPolicy.OpenExternalFailedStatus);
        }
        catch (InvalidOperationException)
        {
            ShowTransientStatus(BrowserPageActionPolicy.OpenExternalFailedStatus);
        }
        catch (Win32Exception)
        {
            ShowTransientStatus(BrowserPageActionPolicy.OpenExternalFailedStatus);
        }
    }

    private void ToggleActivePageBookmark()
    {
        if (activeTab is null
            || !BrowserBookmarkStore.TryNormalizeBookmarkAddress(activeTab.Address, out _))
        {
            ShowTransientStatus(BrowserStrings.Get("status.pageNotBookmarkable"));
            return;
        }

        try
        {
            var didChangeBookmarks = false;
            if (IsAddressBookmarked(activeTab.Address))
            {
                if (bookmarkStore.RemoveAddress(activeTab.Address))
                {
                    ShowTransientStatus(BrowserStrings.Get("status.bookmarkRemoved"));
                    didChangeBookmarks = true;
                }
            }
            else
            {
                var title = activeTab.ActrContent is null
                    ? activeTab.WebView.CoreWebView2?.DocumentTitle
                    : activeTab.DisplayTitle;
                if (bookmarkStore.AddOrUpdate(
                        string.IsNullOrWhiteSpace(title) ? activeTab.DisplayTitle : title,
                        activeTab.Address,
                        DateTimeOffset.UtcNow))
                {
                    ShowTransientStatus(BrowserStrings.Get("status.bookmarkAdded"));
                    didChangeBookmarks = true;
                }
            }

            bookmarkSnapshot = bookmarkStore.Load();
            SyncActiveTabUi();
            if (didChangeBookmarks && !ActrAddressInput.TryGetLocalRecordAddress(activeTab.Address, out _))
            {
                ScheduleBrowserDataSyncAfterLocalChange();
            }
        }
        catch (IOException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.bookmarkUpdateFailed"));
        }
        catch (UnauthorizedAccessException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.bookmarkUpdateFailed"));
        }
    }

    private async void OpenLocalFile()
    {
        if (activeTab is null)
        {
            return;
        }

        using var dialog = new OpenFileDialog
        {
            AddExtension = false,
            CheckFileExists = true,
            CheckPathExists = true,
            Filter = BrowserStrings.Get("dialog.openFile.filter"),
            RestoreDirectory = true,
            Title = BrowserStrings.Get("dialog.openFile.title"),
        };

        if (dialog.ShowDialog(this) != DialogResult.OK)
        {
            return;
        }

        if (string.Equals(Path.GetExtension(dialog.FileName), ".actr", StringComparison.OrdinalIgnoreCase))
        {
            await VerifyLocalActrPackageAsync(dialog.FileName);
            return;
        }

        if (!NavigationPolicy.TryNormalizeLocalFilePath(dialog.FileName, out var fileAddress))
        {
            ShowTransientStatus(BrowserStrings.Get("status.fileOpenRejected"));
            return;
        }

        if (!TryNavigateTabAddress(activeTab, fileAddress, out var errorMessage))
        {
            ShowTransientStatus(errorMessage ?? BrowserStrings.Get("status.fileOpenRejected"));
        }
    }

    private async Task VerifyLocalActrPackageAsync(string path, BrowserTab? destination = null,
        string? displayAddress = null, string? expectedDigest = null, bool recordVisit = true)
    {
        if ((destination ?? activeTab) is not { } tab)
            return;
        tab.CancelRealmNavigation();
        using var cancellation = new CancellationTokenSource();
        tab.RealmNavigation = cancellation;
        var address = displayAddress;
        FormClosedEventHandler onClosed = (_, _) => cancellation.Cancel();
        FormClosed += onClosed;
        bool IsCurrent() => !IsDisposed && !Disposing && tabs.Contains(tab) && tab.RealmNavigation == cancellation;
        try
        {
            address ??= new Uri(Path.GetFullPath(path)).AbsoluteUri;
            if (activeTab == tab)
            {
                statusOverlay.HidePinnedStatus();
                ShowTransientStatus(BrowserStrings.Get("status.actr.verifying"));
            }
            var loader = new ActrPackageLoader(
                WindowsAppPaths.GetLocalAppDataRoot(), isPrivateWindow ? userDataFolder : null);
            var launch = await loader.OpenLocalAsync(path, cancellation.Token);
            if (expectedDigest is not null && launch.Digest != expectedDigest)
            {
                launch.Dispose();
                throw new ActrOpenException(ActrOpenFailure.DigestMismatch, "The cached ACTR package differs from the verified launch.");
            }
            if (!IsCurrent())
            {
                launch.Dispose();
                return;
            }
            await PresentActrAsync(tab, address, launch, IsCurrent, cancellation.Token, recordVisit);
        }
        catch (OperationCanceledException) when (cancellation.IsCancellationRequested)
        {
        }
        catch (Exception error) when (error is IOException or InvalidDataException or UnauthorizedAccessException
            or InvalidOperationException or NotSupportedException or ArgumentException
            or TypeInitializationException)
        {
            if (IsCurrent())
                ShowActrOpenFailure(tab, address, ActrOpenFailure.Classify(error, ActrOpenFailure.InvalidPackage), error);
        }
        finally
        {
            FormClosed -= onClosed;
            if (tab.RealmNavigation == cancellation)
                tab.RealmNavigation = null;
        }
    }

    private void PrintActiveTab()
    {
        if (activeTab?.WebView.CoreWebView2 is not CoreWebView2 coreWebView)
        {
            return;
        }

        try
        {
            coreWebView.ShowPrintUI(CoreWebView2PrintDialogKind.System);
        }
        catch (InvalidOperationException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.printUnavailable"));
        }
        catch (ArgumentException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.printUnavailable"));
        }
    }

    private async Task ClearBrowsingDataAsync()
    {
        if (activeTab?.WebView.CoreWebView2?.Profile is not CoreWebView2Profile profile)
        {
            return;
        }

        var result = MessageBox.Show(
            this,
            BrowserBrowsingDataPolicy.ConfirmationMessage,
            BrowserBrowsingDataPolicy.ConfirmationTitle,
            MessageBoxButtons.OKCancel,
            MessageBoxIcon.Warning,
            MessageBoxDefaultButton.Button2);
        if (result != DialogResult.OK)
        {
            return;
        }

        try
        {
            ShowTransientStatus(BrowserBrowsingDataPolicy.ClearingStatus);
            await profile.ClearBrowsingDataAsync(
                CoreWebView2BrowsingDataKinds.AllSite
                | CoreWebView2BrowsingDataKinds.DiskCache
                | CoreWebView2BrowsingDataKinds.BrowsingHistory
                | CoreWebView2BrowsingDataKinds.DownloadHistory);
            ClearLocalHistory();
            ShowTransientStatus(BrowserBrowsingDataPolicy.ClearedStatus);
        }
        catch (InvalidOperationException)
        {
            ShowTransientStatus(BrowserBrowsingDataPolicy.FailedStatus);
        }
        catch (ArgumentException)
        {
            ShowTransientStatus(BrowserBrowsingDataPolicy.FailedStatus);
        }
    }

    private async Task SaveActiveTabAsPdfAsync()
    {
        if (activeTab?.WebView.CoreWebView2 is not CoreWebView2 coreWebView)
        {
            return;
        }

        using var dialog = new SaveFileDialog
        {
            AddExtension = true,
            DefaultExt = "pdf",
            FileName = BrowserPdfPolicy.GetSuggestedFileName(activeTab.DisplayTitle, activeTab.Address),
            Filter = BrowserStrings.Get("dialog.savePdf.filter"),
            OverwritePrompt = true,
            RestoreDirectory = true,
            Title = BrowserStrings.Get("dialog.savePdf.title"),
        };

        if (dialog.ShowDialog(this) != DialogResult.OK)
        {
            return;
        }

        try
        {
            ShowTransientStatus(BrowserStrings.Get("status.savingPdf"));
            var printSettings = webViewEnvironment?.CreatePrintSettings();
            if (printSettings is not null)
            {
                printSettings.ShouldPrintBackgrounds = true;
            }

            var succeeded = await coreWebView.PrintToPdfAsync(dialog.FileName, printSettings);
            ShowTransientStatus(BrowserPdfPolicy.FormatSaveStatus(succeeded, dialog.FileName));
        }
        catch (InvalidOperationException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.savePdfFailed"));
        }
        catch (ArgumentException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.savePdfFailed"));
        }
        catch (IOException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.savePdfFailed"));
        }
        catch (UnauthorizedAccessException)
        {
            ShowTransientStatus(BrowserStrings.Get("status.savePdfFailed"));
        }
    }

    private void ZoomInActiveTab()
    {
        ApplyActiveTabZoom(BrowserZoomPolicy.ZoomIn(GetActiveTabZoomFactor()));
    }

    private void ZoomOutActiveTab()
    {
        ApplyActiveTabZoom(BrowserZoomPolicy.ZoomOut(GetActiveTabZoomFactor()));
    }

    private void ResetActiveTabZoom()
    {
        ApplyActiveTabZoom(BrowserZoomPolicy.Reset());
    }

    private double GetActiveTabZoomFactor()
    {
        return activeTab is null
            ? BrowserZoomPolicy.DefaultZoomFactor
            : BrowserZoomPolicy.Normalize(activeTab.WebView.ZoomFactor);
    }

    private void ApplyActiveTabZoom(double zoomFactor)
    {
        if (activeTab is null)
        {
            return;
        }

        var normalizedZoom = BrowserZoomPolicy.Normalize(zoomFactor);
        activeTab.WebView.ZoomFactor = normalizedZoom;
        ShowTransientStatus(BrowserStrings.Format(
            "status.zoomLevel",
            BrowserZoomPolicy.FormatZoom(normalizedZoom)));
        SyncActiveTabUi();
    }

    private void OpenFindBar()
    {
        if (activeTab is null || overviewPanel.Visible)
            return;
        if (!findBar.ContainsFocus)
            findOrigin = CaptureFocus();
        if (isFullScreen)
            windowedFindBarVisible = true;
        DirectFocus(BrowserFocusTarget.Find);
    }

    private void CloseFindBar()
    {
        var restore = findBar.ContainsFocus;
        var origin = findOrigin;
        DismissFindBar();
        if (restore)
            RestoreFocus(origin);
    }

    private void DismissFindBar()
    {
        findOrigin = null;
        windowedFindBarVisible = false;
        ReleaseSurfaceFocus(findBar);
        findBar.Hide();
    }

    private void SyncFullScreenState(BrowserTab tab)
    {
        if (activeTab != tab)
        {
            return;
        }

        if (tab.LibraryContent is null && tab.WebView.CoreWebView2?.ContainsFullScreenElement == true)
        {
            isPageFullScreen = true;
        }
        else
        {
            isPageFullScreen = false;
        }

        ApplyFullScreenState();
    }

    private void RequestExitFullScreen()
    {
        if (isPageFullScreen && activeTab?.WebView.CoreWebView2 is CoreWebView2 coreWebView)
        {
            _ = TryExitDocumentFullScreenAsync(coreWebView);
            isPageFullScreen = false;
        }
        else if (isBrowserFullScreen)
        {
            isBrowserFullScreen = false;
        }

        ApplyFullScreenState();
    }

    private static async Task TryExitDocumentFullScreenAsync(CoreWebView2 coreWebView)
    {
        try
        {
            await coreWebView.ExecuteScriptAsync(
                "if (document.fullscreenElement) document.exitFullscreen();");
        }
        catch (InvalidOperationException)
        {
        }
        catch (ArgumentException)
        {
        }
    }

    private void ToggleBrowserFullScreen()
    {
        if (activeTab is null)
        {
            return;
        }

        isBrowserFullScreen = !isBrowserFullScreen;
        ApplyFullScreenState();
    }

    private void ApplyFullScreenState()
    {
        if (isBrowserFullScreen || isPageFullScreen)
        {
            EnterFullScreenMode();
        }
        else
        {
            ExitFullScreenMode();
        }
    }

    private void EnterFullScreenMode()
    {
        if (isFullScreen)
        {
            return;
        }

        fullScreenOrigin = CaptureFocus();
        windowedFormBorderStyle = FormBorderStyle;
        windowedWindowState = WindowState;
        windowedTopMost = TopMost;
        windowedToolbarVisible = toolbar.Visible;
        windowedFindBarVisible = findBar.Visible;

        SuspendLayout();
        toolbar.Visible = false;
        findBar.Visible = false;
        FormBorderStyle = FormBorderStyle.None;
        WindowState = FormWindowState.Maximized;
        TopMost = true;
        isFullScreen = true;
        ResumeLayout(performLayout: true);
        DirectFocus(BrowserFocusTarget.Content);
    }

    private void ExitFullScreenMode()
    {
        if (!isFullScreen)
        {
            return;
        }

        SuspendLayout();
        FormBorderStyle = windowedFormBorderStyle;
        WindowState = windowedWindowState;
        TopMost = windowedTopMost;
        toolbar.Visible = windowedToolbarVisible;
        findBar.Visible = windowedFindBarVisible;
        isFullScreen = false;
        ResumeLayout(performLayout: true);

        // An explicit Ctrl+L or Ctrl+F in full screen supersedes the entry bookmark.
        if (!toolbar.AddressFocused && !findBar.ContainsFocus)
            RestoreFocus(fullScreenOrigin);
        fullScreenOrigin = null;

        SyncActiveTabUi();
    }

    private async Task FindInActiveTabAsync(string query, bool forward)
    {
        if (activeTab?.WebView.CoreWebView2 is null)
        {
            return;
        }

        if (string.IsNullOrWhiteSpace(query))
        {
            ShowTransientStatus(BrowserStrings.Get("status.find.emptyQuery"));
            return;
        }

        lastFindQuery = query;
        var result = await activeTab.WebView.CoreWebView2.ExecuteScriptAsync(
            BrowserFindPolicy.BuildWindowFindScript(query, forward));
        ShowTransientStatus(BrowserStrings.Get(
            BrowserFindPolicy.IsFoundResult(result) ? "status.find.matchFound" : "status.find.noMatch"));
    }

    private void RepeatFind(bool forward)
    {
        var query = findBar.Visible ? findBar.Query : lastFindQuery;
        if (string.IsNullOrWhiteSpace(query))
        {
            OpenFindBar();
            return;
        }

        _ = FindInActiveTabAsync(query, forward);
    }

    private void NavigateRealm(BrowserTab tab, string address, bool recordActrVisit)
    {
        if (tab.HostMessageBridge is not null)
        {
            _ = DiscoverRealmAsync(tab, address, recordActrVisit);
            return;
        }
        tab.InitialAddress = address;
        tab.PendingRealmInput = new PendingRealmInput(address, recordActrVisit);
        ShowWebContent(tab);
        RetryTabInitialization(tab, recordActrVisit);
        SyncActiveTabUi();
    }

    private void NavigateAddress(string address, bool recordActrVisit = true)
    {
        if (activeTab is not { } tab)
        {
            return;
        }

        tab.CancelRealmNavigation();
        tab.RetriedActrRenderer = false;
        if (ActrAddressInput.IsActrInput(address))
        {
            NavigateRealm(tab, address, recordActrVisit);
            toolbar.CommitAddressEdit();
            DirectFocus(BrowserFocusTarget.Content);
            return;
        }

        if (!BrowserAddressInputPolicy.TryResolveAddressInput(
            address,
            searchSettingsSnapshot.SearchEngineId,
            out var resolvedAddress,
            out _))
        {
            ShowTransientStatus(BrowserStrings.Get("status.addressInvalid"));
            return;
        }

        if (!TryNavigateTabAddress(tab, resolvedAddress, out var errorMessage))
        {
            ShowTransientStatus(errorMessage ?? BrowserStrings.Get("status.addressInvalid"));
            return;
        }

        toolbar.CommitAddressEdit();
        DirectFocus(BrowserFocusTarget.Content);
    }

#if ACTRIUM_CORE_BINDINGS
    private async Task DiscoverRealmAsync(BrowserTab tab, string input, bool recordVisit = true)
    {
        tab.CancelRealmNavigation();
        using var navigation = new CancellationTokenSource();
        tab.RealmNavigation = navigation;
        var pending = new PendingRealmInput(input, recordVisit);
        tab.PendingRealmInput = pending;
        string priorAddress = tab.Address;
        bool IsCurrent() => !IsDisposed && !Disposing && tabs.Contains(tab)
            && tab.RealmNavigation == navigation && tab.Address == priorAddress;
        try
        {
            if (tab.IsLoading)
            {
                tab.IsLoading = false;
                tab.WebView.CoreWebView2?.Stop();
            }
            if (activeTab == tab)
            {
                statusOverlay.HidePinnedStatus();
                SyncActiveTabUi();
                ShowTransientStatus(BrowserStrings.Get("status.actr.discoveringRealm"));
            }
            SyncTabStrip();
            var root = WindowsAppPaths.GetLocalAppDataRoot();
            var discovery = new ActrRealmDiscovery(root);
            var address = await Task.Run(() => ParseRealmInput(discovery, input), navigation.Token);
            if (!IsCurrent())
                return;
            pending.DisplayAddress = address.Address;
            if (activeTab == tab)
                SyncActiveTabUi();

            var realm = await Task.Run(async () =>
            {
                var candidate = await discovery.LoadProfileAsync(address, navigation.Token).ConfigureAwait(false);
#if ACTRIUM_RUNTIME_BINDINGS
                await new ActrRealmAdmission(root).AdmitAsync(address, candidate, navigation.Token).ConfigureAwait(false);
#endif
                return candidate;
            }, navigation.Token);
            if (!IsCurrent())
                return;
            if (!discovery.IsCurrent(realm))
                throw new ActrOpenException(ActrOpenFailure.RealmUnverified, "The Realm Profile changed while opening the application.");
#if ACTRIUM_RUNTIME_BINDINGS
            pending.MarkAdmitted();
            await VerifyRealmFrontForTabAsync(tab, root, realm, IsCurrent, navigation.Token, recordVisit);
#else
            ShowActrOpenFailure(tab, address.Address, ActrOpenFailure.HostFeatureMissing);
#endif
        }
        catch (OperationCanceledException)
        {
            if (IsCurrent() && !navigation.IsCancellationRequested)
                ShowActrOpenFailure(tab, tab.PendingRealmAddress, ActrOpenFailure.DownloadFailed);
        }
        catch (Exception error) when (error is IOException or InvalidDataException or UnauthorizedAccessException
            or InvalidOperationException or TypeInitializationException or System.Text.Json.JsonException)
        {
            if (IsCurrent())
                ShowActrOpenFailure(tab, tab.PendingRealmAddress, ActrOpenFailure.Classify(error), error);
        }
        finally
        {
            if (tab.RealmNavigation == navigation)
            {
                tab.RealmNavigation = null;
                tab.PendingRealmInput = null;
                if (!IsDisposed && !Disposing)
                {
                    SyncActiveTabUi();
                    SyncTabStrip();
                }
            }
        }
    }

    private static ActrRealmAddress ParseRealmInput(ActrRealmDiscovery discovery, string input)
    {
        try
        {
            return discovery.ParseAddress(input);
        }
        catch (InvalidDataException error)
        {
            throw new ActrOpenException(ActrOpenFailure.InvalidLink, "The ACTR address could not be parsed.", error);
        }
    }

#if ACTRIUM_RUNTIME_BINDINGS
    private async Task VerifyRealmFrontForTabAsync(
        BrowserTab tab, string root, DiscoveredRealm realm, Func<bool> isCurrent, CancellationToken cancellation,
        bool recordVisit)
    {
        string? localFile = null;
        if (ActrRealmFrontLoader.LocalPolicy(realm) is not null)
        {
            if (activeTab != tab || !isCurrent())
                return;
            using var dialog = new OpenFileDialog
            {
                CheckFileExists = true,
                CheckPathExists = true,
                RestoreDirectory = true,
                Filter = BrowserStrings.Get("dialog.actr.localFrontFilter"),
                Title = BrowserStrings.Get("dialog.actr.localFrontTitle"),
            };
            if (dialog.ShowDialog(this) != DialogResult.OK || !isCurrent())
                return;
            localFile = dialog.FileName;
        }

        var loader = new ActrRealmFrontLoader(root, isPrivateWindow ? userDataFolder : null);
        var front = await Task.Run(() => loader.OpenAsync(realm, localFile, cancellation), cancellation);
        if (!isCurrent())
        {
            front.Dispose();
            return;
        }
        var service = new ActrTabService(root, realm, front);
        await PresentActrAsync(tab, realm.Address, front.Launch,
            isCurrent, cancellation, recordVisit, service.ReceiveAsync, service.DisposeAsync, service.BindPublisher,
            (front.PublisherIdentity, realm.Profile.applicationTemplateId),
            () => loader.CommitInstalledProfile(realm, front, remember: !isPrivateWindow),
            realm.Profile.realmName, discoverySource: service);
    }
#endif
#else
    private Task DiscoverRealmAsync(BrowserTab tab, string input, bool recordVisit = true)
    {
        var address = ActrAddressInput.GetPendingAddress(input);
        var code = address.Length == 0 && !input.TrimStart().StartsWith("ri_", StringComparison.Ordinal)
            ? ActrOpenFailure.InvalidLink
            : ActrOpenFailure.HostFeatureMissing;
        ShowActrOpenFailure(tab, address, code);
        return Task.CompletedTask;
    }
#endif

    private void ShowActrOpenFailure(BrowserTab tab, string? address, string code, Exception? error = null,
        string? rendererReason = null)
    {
        code = BrowserActrErrorPolicy.KnownCode(code);
        var safeAddress = address is not null && NavigationPolicy.TryGetDiscoveryAddress(address, out _)
            ? address : ActrOpenFailure.SafeAddress(address);
        Trace.TraceWarning("ACTR tab {0} reported {1} ({2}).", tab.Id, code, error?.GetType().Name ?? "Host");
        var sameAddress = safeAddress.Length != 0 && tab.ActrContent is { } running
            && running.RendererStopped?.IsCompleted != true
            && ActrOpenFailure.SafeAddress(running.Address) == safeAddress;
        if (!ActrOpenFailure.ShouldReplaceRunningApp(sameAddress, code))
            return;

        tab.PendingRealmInput = null;
        tab.PendingDiscoveryAddress = null;
        tab.Address = safeAddress;
        tab.ActrOpenError = code;
        tab.Favicon = null;
        tab.Snapshot = null;
        if (activeTab == tab)
            statusOverlay.HidePinnedStatus();
        if (code is ActrOpenFailure.Unknown or ActrOpenFailure.DownloadFailed or ActrOpenFailure.StorageFailed
            or ActrOpenFailure.InvalidPackage or ActrOpenFailure.GuestCrashed or ActrOpenFailure.GuestStartFailed)
            code = DiagnosticLog.Record(code, safeAddress, rendererReason ?? error?.GetBaseException().Message ?? code);
        DisplayTabError(tab, BrowserActrErrorPolicy.Title(code), BrowserActrErrorPolicy.BuildErrorDocument(code));
        SyncActiveTabUi();
    }

    private bool TryNavigateTabAddress(BrowserTab tab, string address, out string? errorMessage)
    {
        tab.CancelRealmNavigation();
        if (NavigationPolicy.IsHomeAddress(address))
        {
            NavigateHomeDocument(tab);
            errorMessage = null;
            return true;
        }
        if (ActrAddressInput.IsActrInput(address))
        {
            NavigateRealm(tab, address, recordActrVisit: true);
            errorMessage = null;
            return true;
        }
        if (tab.HostMessageBridge is null)
        {
            if (!NavigationPolicy.TryNormalizeAddress(address, out var target))
            {
                errorMessage = BrowserStrings.Get("status.addressNotNormalizable");
                return false;
            }
            // The last accepted navigation wins even while WebView2 or its bridge is attaching.
            tab.InitialAddress = target;
            tab.Address = target;
            ShowWebContent(tab);
            RetryTabInitialization(tab, recordActrVisit: true);
            SyncActiveTabUi();
            errorMessage = null;
            return true;
        }

        if (TryGetActrFile(address, out var package))
        {
            _ = VerifyLocalActrPackageAsync(package, tab);
            errorMessage = null;
            return true;
        }
        if (NavigationPolicy.TryGetSystemPageAddress(address, out var systemAddress))
        {
            NavigateSystemDocument(tab, systemAddress);
            errorMessage = null;
            return true;
        }

        if (!NavigationPolicy.TryNormalizeAddress(address, out var normalizedAddress))
        {
            errorMessage = BrowserStrings.Get("status.addressNotNormalizable");
            return false;
        }

        ShowWebContent(tab);
        // The new address is displayed before WebView2 dispatches NavigationStarting.
        tab.WebVerdict = BrowserTabSecurityState.Unknown;
        tab.Address = normalizedAddress;
        tab.IsShowingErrorPage = false;
        tab.ActrOpenError = null;

        tab.WebView.CoreWebView2.Navigate(normalizedAddress);
        SyncActiveTabUi();
        SyncTabStrip();
        errorMessage = null;
        return true;
    }

    private static bool TryGetActrFile(string? address, out string path)
    {
        if (Uri.TryCreate(address, UriKind.Absolute, out var uri) && uri.IsFile
            && string.Equals(Path.GetExtension(uri.LocalPath), ".actr", StringComparison.OrdinalIgnoreCase))
        {
            path = uri.LocalPath;
            return true;
        }
        path = string.Empty;
        return false;
    }

    private void ShowNavigationError(BrowserTab tab, string errorStatus)
    {
        tab.ActrOpenError = null;
        DisplayTabError(tab, BrowserNavigationErrorPolicy.DefaultTitle,
            BrowserNavigationErrorPolicy.BuildErrorDocument(tab.Address, errorStatus));
    }

    private void DisplayTabError(BrowserTab tab, string title, string document)
    {
        tab.IsShowingErrorPage = true;
        tab.IsLoading = false;
        tab.Title = title;
        NavigateGeneratedDocument(tab, document);
        SyncActiveTabUi();
        SyncTabStrip();
    }

    private void UpdateWindowTitle(string documentTitle)
    {
        Text = GetProductWindowTitle();
    }

    private string GetProductWindowTitle()
    {
        return BrowserStrings.Get(
            isPrivateWindow ? "window.title.privateProduct" : "window.title.product");
    }

    private void SyncActiveTabUi()
    {
        if (activeTab is null)
        {
            toolbar.SetAddress(null, string.Empty);
            toolbar.SetNavigationState(canGoBack: false, canGoForward: false, canReload: false);
            toolbar.SetBookmarkState(canBookmark: false, isBookmarked: false);
            appMenu.SetNavigationState(
                canGoBack: false,
                canGoForward: false,
                isLoading: false,
                hasActiveTab: false,
                canCopyPageAddress: false,
                canOpenInDefaultBrowser: false,
                canReopenClosedTab: closedTabs.CanReopen,
                canBookmarkPage: false,
                isActivePageBookmarked: false,
                canOpenLastDownload: HasCompletedDownload(),
                canZoomIn: false,
                canZoomOut: false,
                canResetZoom: false);
            UpdateWindowTitle(BrowserStrings.Get("window.title.product"));
            return;
        }

        var webTab = activeTab.RendererPresentation is null && !activeTab.IsShowingStartPage;
        var canGoBack = webTab && activeTab.WebView.CoreWebView2?.CanGoBack == true;
        var canGoForward = webTab && activeTab.WebView.CoreWebView2?.CanGoForward == true;
        var zoomFactor = GetActiveTabZoomFactor();
        var canCopyPageAddress = BrowserPageActionPolicy.TryGetCopyableAddress(activeTab.Address, out _);
        var canOpenInDefaultBrowser = BrowserPageActionPolicy.TryGetExternalAddress(activeTab.Address, out _);
        var canBookmarkPage = BrowserBookmarkStore.TryNormalizeBookmarkAddress(activeTab.Address, out _);
        var isActivePageBookmarked = canBookmarkPage && IsAddressBookmarked(activeTab.Address);
        var appTitle = activeTab.ActrContent is null ? null : activeTab.DisplayTitle;
        toolbar.SetAddress(activeTab.Id, activeTab.Address, appTitle, activeTab.PendingRealmAddress);
        toolbar.SetNavigationState(
            canGoBack,
            canGoForward,
            activeTab.PendingRealmInput is not null
                || BrowserPageActionPolicy.CanReload(
                    activeTab.Address, activeTab.PendingDiscoveryAddress, activeTab.CanRetryInitialization));
        toolbar.SetBookmarkState(canBookmarkPage, isActivePageBookmarked);
        appMenu.SetNavigationState(
            canGoBack,
            canGoForward,
            activeTab.IsNavigating,
            hasActiveTab: true,
            canCopyPageAddress,
            canOpenInDefaultBrowser,
            canReopenClosedTab: closedTabs.CanReopen,
            canBookmarkPage,
            isActivePageBookmarked,
            canOpenLastDownload: HasCompletedDownload(),
            canZoomIn: webTab && BrowserZoomPolicy.CanZoomIn(zoomFactor),
            canZoomOut: webTab && BrowserZoomPolicy.CanZoomOut(zoomFactor),
            canResetZoom: webTab && BrowserZoomPolicy.CanReset(zoomFactor),
            canResetGuestPermissions: activeTab.ActrContent?.GuestPermissions?.CanPersist == true,
            canUseDocumentCommands: activeTab.LibraryContent is null);
        UpdateWindowTitle(activeTab.DisplayTitle);
    }

    private bool HasCompletedDownload()
    {
        return !string.IsNullOrWhiteSpace(lastCompletedDownloadPath);
    }

    private bool IsAddressBookmarked(string? address)
    {
        if (!BrowserBookmarkStore.TryNormalizeBookmarkAddress(address, out var normalizedAddress))
        {
            return false;
        }

        return bookmarkSnapshot.Items.Any(item =>
            NavigationPolicy.SameNormalizedAddress(item.Address, normalizedAddress));
    }

    private void RecordHistoryVisit(BrowserTab tab)
    {
        if (isPrivateWindow)
        {
            return;
        }

        try
        {
            var title = tab.ActrContent is null ? tab.WebView.CoreWebView2?.DocumentTitle : tab.DisplayTitle;
            var recorded = historyStore.AddVisit(
                string.IsNullOrWhiteSpace(title) ? tab.DisplayTitle : title,
                tab.Address,
                DateTimeOffset.UtcNow);
            if (recorded && tab.ActrContent is null)
                ScheduleBrowserDataSyncAfterLocalChange();
            if (recorded && activeTab?.IsShowingStartPage == true)
                ShowStartPage();
        }
        catch (Exception error) when (error is SqliteException or IOException or UnauthorizedAccessException)
        {
            Trace.TraceWarning("Could not record a visit for tab {0} ({1}).", tab.Id, error.GetType().Name);
        }
    }

    private void ClearLocalHistory()
    {
        if (isPrivateWindow)
        {
            return;
        }

        try
        {
            historyStore.Clear();
            if (activeTab?.IsShowingStartPage == true)
                ShowStartPage();
            else if (activeTab is { LibraryContent: { IsReady: true, Address: NavigationPolicy.HistoryAddress } history } tab)
                _ = RefreshLibraryAsync(tab, history);
            ScheduleBrowserDataSyncAfterLocalChange();
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    private void UpdateTabBadge(BrowserTab tab)
    {
        if (!IsDisposed && !Disposing && tabs.Contains(tab))
            toolbar.TabStrip.UpdateSecurityState(tab.Id, tab.SecurityState);
    }

    private void SyncTabStrip()
    {
        PruneEmptyGroups();
        toolbar.TabStrip.UpdateTabs(
            tabs.Select(tab => new BrowserTabHeader(
                tab.Id,
                tab.DisplayTitle,
                tab.IsNavigating,
                tab.Favicon,
                tab.GroupId,
                tab.SecurityState,
                tab.IsUnavailable,
                tab.ShowsAddressSecurity)).ToList(),
            tabGroups.Select(g => new BrowserTabGroupHeader(g.Id, g.Name, g.Color, g.IsCollapsed)).ToList(),
            activeTab?.Id);
        if (overviewPanel.Visible)
        {
            // The overview mirrors the same tab set: every tab strip refresh
            // (title change, close, activation) keeps the open grid current.
            SyncOverview();
        }
    }

    /// <summary>
    /// Pushes the current tab set into the overview grid: titles, cached
    /// snapshots and the active flag. Web tab snapshots stay owned (and
    /// disposed) by their BrowserTab, and start-page cards borrow the single
    /// window-owned bitmap; the panel only borrows either.
    /// </summary>
    private void SyncOverview()
    {
        overviewPanel.UpdateCards(
            tabs.Select(tab => new BrowserTabOverviewCard(
                tab.Id,
                tab.DisplayTitle,
                tab.IsShowingStartPage ? startPageSnapshot : tab.Snapshot,
                tab == activeTab)).ToList());
    }

    private void ToggleTabOverview()
    {
        if (overviewPanel.Visible)
        {
            HideTabOverview();
        }
        else
        {
            ShowTabOverview();
        }
    }

    private void ShowTabOverview()
    {
        // Display cached cards immediately while the focused tab refreshes.
        if (activeTab is BrowserTab tab)
        {
            if (tab.IsShowingStartPage)
            {
                CaptureStartPageSnapshot();
            }
            else
            {
                if (tab.RendererPresentation is not null)
                    CancelSnapshotCapture(tab);
                _ = CaptureTabSnapshotAsync(tab);
            }
        }

        overviewOrigin = CaptureFocus();
        SyncOverview();
        overviewPanel.Visible = true;
        // Above the WebView2 child HWND; the status overlay stays topmost.
        overviewPanel.BringToFront();
        statusOverlay.BringToFront();
        toolbar.SetOverviewActive(true);
        DirectFocus(BrowserFocusTarget.Overview);
    }

    private void HideTabOverview()
    {
        if (!overviewPanel.Visible)
            return;
        var origin = overviewOrigin;
        DismissOverview();
        RestoreFocus(origin);
    }

    private void DismissOverview()
    {
        if (!overviewPanel.Visible)
            return;
        overviewOrigin = null;
        ReleaseSurfaceFocus(overviewPanel);
        overviewPanel.Visible = false;
        toolbar.SetOverviewActive(false);
    }

    private HostBridgeActions CreateHostBridgeActions()
    {
        return new HostBridgeActions(
            ActriumCore.LoadStatus,
            OpenTabFromHostAsync,
            CloseTabFromHostAsync,
            SelectTabFromHostAsync,
            NavigateFromHostAsync,
            GetTabsForHost,
            GetActiveTabForHost);
    }

    private async Task<HostOpenTabPayload> OpenTabFromHostAsync(Guid sourceTabId, HostOpenTabRequest request)
    {
        var requestedAddress = FirstNonBlank(request.Url, request.Address, request.AppUrl);
        var initialAddress = NormalizeOptionalHostAddress(sourceTabId, requestedAddress);
        var tab = await CreateTabAsync(initialAddress,
            activation: request.Activate == false ? TabActivation.Background : TabActivation.Select);

        if (!string.IsNullOrWhiteSpace(request.Title))
        {
            tab.Title = request.Title.Trim();
            SyncActiveTabUi();
            SyncTabStrip();
        }

        var payload = BuildHostTabPayload(tab);
        return new HostOpenTabPayload(payload.TabId, payload);
    }

    private async Task<bool> CloseTabFromHostAsync(Guid sourceTabId, HostCloseTabRequest request)
    {
        var targetTabId = ResolveOptionalHostTabId(request.TabId, sourceTabId);
        if (!tabs.Any(tab => tab.Id == targetTabId))
        {
            return false;
        }

        if (targetTabId == sourceTabId)
        {
            BeginInvoke(new MethodInvoker(async () => await CloseTabAsync(targetTabId)));
            return true;
        }

        await CloseTabAsync(targetTabId);
        return true;
    }

    private Task<bool> SelectTabFromHostAsync(HostSelectTabRequest request)
    {
        var targetTabId = ResolveRequiredHostTabId(request.TabId);
        if (!tabs.Any(tab => tab.Id == targetTabId))
        {
            return Task.FromResult(false);
        }

        ActivateTab(targetTabId);
        return Task.FromResult(true);
    }

    private Task<HostTabPayload> NavigateFromHostAsync(Guid sourceTabId, HostNavigateRequest request)
    {
        var targetTabId = ResolveOptionalHostTabId(request.TabId, sourceTabId);
        var targetTab = tabs.FirstOrDefault(tab => tab.Id == targetTabId);
        if (targetTab is null)
        {
            throw new HostBridgeException("unknown_tab", "The requested tab does not exist.");
        }

        var address = FirstNonBlank(request.Url, request.Address);
        if (string.IsNullOrWhiteSpace(address))
        {
            throw new HostBridgeException("invalid_url", "Navigate requires a URL or address.");
        }

        if (!TryNavigateTabAddress(targetTab, address, out var errorMessage))
        {
            throw new HostBridgeException("invalid_url", errorMessage ?? "Enter a valid URL.");
        }

        return Task.FromResult(BuildHostTabPayload(targetTab));
    }

    private HostTabsPayload GetTabsForHost()
    {
        return new HostTabsPayload(
            activeTab?.Id.ToString("D"),
            tabs.Select(BuildHostTabPayload).ToList());
    }

    private HostTabPayload? GetActiveTabForHost()
    {
        return activeTab is null ? null : BuildHostTabPayload(activeTab);
    }

    private HostTabPayload BuildHostTabPayload(BrowserTab tab)
    {
        return new HostTabPayload(
            tab.Id.ToString("D"),
            tab.DisplayTitle,
            tab.Address,
            activeTab == tab,
            tab.IsLoading,
            tab.WebView.CoreWebView2?.CanGoBack == true,
            tab.WebView.CoreWebView2?.CanGoForward == true);
    }

    private string? NormalizeOptionalHostAddress(Guid sourceTabId, string? requestedAddress)
    {
        if (string.IsNullOrWhiteSpace(requestedAddress)
            || NavigationPolicy.IsHomeAddress(requestedAddress))
        {
            return null;
        }

        if (NavigationPolicy.IsHistoryAddress(requestedAddress))
        {
            return NavigationPolicy.HistoryAddress;
        }

        if (NavigationPolicy.IsBookmarksAddress(requestedAddress))
        {
            return NavigationPolicy.BookmarksAddress;
        }

        if (ActrAddressInput.IsActrInput(requestedAddress)
            && ActrAddressInput.TryGetRestoreAddress(requestedAddress, out var actrAddress)
            && CanOpenSavedActrAddress(sourceTabId, actrAddress))
        {
            return actrAddress;
        }

        if (NavigationPolicy.TryNormalizeAddress(requestedAddress, out var normalizedAddress))
        {
            return normalizedAddress;
        }

        throw new HostBridgeException("invalid_url", "Open tab requires a browser-safe URL or address.");
    }

    private bool CanOpenSavedActrAddress(Guid sourceTabId, string address)
    {
        var source = tabs.FirstOrDefault(tab => tab.Id == sourceTabId);
        if (source is null)
            return false;

        if (NavigationPolicy.IsBookmarksAddress(source.Address) && IsAddressBookmarked(address))
            return true;

        return NavigationPolicy.IsHistoryAddress(source.Address)
            && historyStore.Load().Items.Any(item => item.Address == address);
    }

    private static string? FirstNonBlank(params string?[] values)
    {
        return values.FirstOrDefault(value => !string.IsNullOrWhiteSpace(value));
    }

    private static Guid ResolveOptionalHostTabId(string? rawTabId, Guid defaultTabId)
    {
        if (string.IsNullOrWhiteSpace(rawTabId))
        {
            return defaultTabId;
        }

        return ResolveRequiredHostTabId(rawTabId);
    }

    private static Guid ResolveRequiredHostTabId(string? rawTabId)
    {
        if (!Guid.TryParse(rawTabId, out var tabId))
        {
            throw new HostBridgeException("invalid_tab_id", "A valid tabId is required.");
        }

        return tabId;
    }

    private void RestoreWindowState()
    {
        if (!shouldRestoreWindowState)
        {
            return;
        }

        var snapshot = windowStateStore.LoadOrCreate(Screen.FromControl(this).WorkingArea);
        StartPosition = FormStartPosition.Manual;
        Bounds = EnsureVisibleWindowBounds(new Rectangle(
            snapshot.X,
            snapshot.Y,
            snapshot.Width,
            snapshot.Height));

        if (snapshot.IsMaximized)
        {
            WindowState = FormWindowState.Maximized;
        }
    }

    private void PersistWindowState()
    {
        try
        {
            var effectiveWindowState = isFullScreen ? windowedWindowState : WindowState;
            var bounds = effectiveWindowState == FormWindowState.Normal ? Bounds : RestoreBounds;
            windowStateStore.Save(windowStateStore.CreateSnapshot(
                bounds.X,
                bounds.Y,
                bounds.Width,
                bounds.Height,
                effectiveWindowState == FormWindowState.Maximized));
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    private static Rectangle EnsureVisibleWindowBounds(Rectangle bounds)
    {
        foreach (var screen in Screen.AllScreens)
        {
            if (screen.WorkingArea.IntersectsWith(bounds))
            {
                return bounds;
            }
        }

        var workingArea = Screen.PrimaryScreen?.WorkingArea ?? bounds;
        var width = workingArea.Width > 0 ? Math.Min(bounds.Width, workingArea.Width) : bounds.Width;
        var height = workingArea.Height > 0 ? Math.Min(bounds.Height, workingArea.Height) : bounds.Height;
        return new Rectangle(
            workingArea.Left + Math.Max(0, (workingArea.Width - width) / 2),
            workingArea.Top + Math.Max(0, (workingArea.Height - height) / 2),
            width,
            height);
    }

    private void PersistSession()
    {
        try
        {
            var activeIndex = 0;
            var tabSnapshots = new List<BrowserSessionTabSnapshot>();
            foreach (var tab in tabs)
            {
                if (tab == activeTab)
                    activeIndex = tabSnapshots.Count;
                if (!string.IsNullOrEmpty(tab.Address) && ActrOpenFailure.ShouldRestoreSession(tab.ActrOpenError))
                    tabSnapshots.Add(new BrowserSessionTabSnapshot(tab.DisplayTitle, tab.Address, tab.Id.ToString("D")));
            }
            activeIndex = Math.Min(activeIndex, Math.Max(0, tabSnapshots.Count - 1));
            sessionStore.SaveTabs(tabSnapshots, activeIndex);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    private void ShowStartupError(Exception error)
    {
        startupFailed = true;
        Trace.TraceError("Could not initialize the browser window ({0}).", error.GetType().Name);
        // Initial Load can fail before Application.Run starts pumping messages.
        BeginInvoke(() =>
        {
            if (Environment.UserInteractive)
                MessageBox.Show(this, BrowserStrings.Get("error.startupWebView"), BrowserStrings.Get("error.cannotStart"),
                    MessageBoxButtons.OK, MessageBoxIcon.Error);
            Close();
        });
    }
}

internal sealed class BrowserNewWindowRequestedEventArgs : EventArgs
{
    public BrowserNewWindowRequestedEventArgs(string? initialUrl)
    {
        InitialUrl = initialUrl;
    }

    public string? InitialUrl { get; }
}

/// <summary>
/// How long a status stays on screen. Transient statuses (hover link
/// targets, ephemeral confirmations) auto-hide after a few seconds; pinned
/// statuses (user-invoked results such as the sync status report) persist
/// until Escape, a click on the overlay, or the next navigation.
/// </summary>
internal enum BrowserStatusKind
{
    Transient,
    Pinned,
}

/// <summary>
/// Bottom-left status bubble above the content host, replacing the removed
/// fixed toolbar status column (macOS structure: no status bar; Chrome
/// detail: a floating status bubble). Lives as a sibling of the web view
/// host and keeps itself glued to its parent's bottom-left corner.
/// </summary>
internal sealed class BrowserStatusOverlay : Label
{
    private const int TransientDurationMilliseconds = 4000;

    private readonly System.Windows.Forms.Timer hideTimer;
    private BrowserTheme theme = BrowserTheme.Light;
    private Control? subscribedParent;

    public BrowserStatusOverlay()
    {
        AutoSize = true;
        Visible = false;
        hideTimer = new System.Windows.Forms.Timer
        {
            Interval = TransientDurationMilliseconds,
        };
        hideTimer.Tick += (_, _) => HideStatus();
        // Clicking a status dismisses it, pinned or not.
        Click += (_, _) => HideStatus();
    }

    public BrowserStatusKind Kind { get; private set; }

    public void ShowStatus(string status, BrowserStatusKind kind)
    {
        hideTimer.Stop();
        if (string.IsNullOrWhiteSpace(status))
        {
            // An empty transient update (e.g. the pointer leaving a link)
            // must not dismiss a pinned result the user asked for.
            if (kind == BrowserStatusKind.Pinned || Kind != BrowserStatusKind.Pinned)
            {
                HideStatus();
            }

            return;
        }

        Kind = kind;
        Text = status;
        Visible = true;
        BringToFront();
        if (kind == BrowserStatusKind.Transient)
        {
            hideTimer.Start();
        }
    }

    public void HideStatus()
    {
        hideTimer.Stop();
        Visible = false;
        Text = string.Empty;
        Kind = BrowserStatusKind.Transient;
    }

    /// <summary>Dismissal trigger for navigations: only a pinned status reacts.</summary>
    public void HidePinnedStatus()
    {
        if (Kind == BrowserStatusKind.Pinned)
        {
            HideStatus();
        }
    }

    public void ApplyTheme(BrowserTheme theme)
    {
        this.theme = theme;
        var dpi = DeviceDpi;
        BackColor = theme.StatusBackground;
        ForeColor = theme.BarForeground;
        Font = BrowserThemeManager.Instance.GetUiFont(dpi);
        Padding = new Padding(
            BrowserTheme.Metrics.Scale(10, dpi),
            BrowserTheme.Metrics.Scale(4, dpi),
            BrowserTheme.Metrics.Scale(10, dpi),
            BrowserTheme.Metrics.Scale(4, dpi));
        Invalidate();
    }

    protected override void OnPaint(PaintEventArgs args)
    {
        base.OnPaint(args);
        // Hairline border so the bubble reads as a surface over any page.
        var thickness = BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.BorderThickness, DeviceDpi);
        using var pen = new Pen(theme.Border, thickness);
        var inset = thickness / 2f;
        args.Graphics.DrawRectangle(pen, inset, inset, Width - thickness, Height - thickness);
    }

    protected override void OnSizeChanged(EventArgs args)
    {
        base.OnSizeChanged(args);
        Reposition();
    }

    protected override void OnParentChanged(EventArgs args)
    {
        base.OnParentChanged(args);
        // Parent already points at the new parent here, so the previous
        // subscription target is tracked explicitly.
        if (subscribedParent is not null)
        {
            subscribedParent.Resize -= OnParentResize;
        }

        subscribedParent = Parent;
        if (subscribedParent is not null)
        {
            subscribedParent.Resize += OnParentResize;
            Reposition();
        }
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
        {
            hideTimer.Dispose();
        }

        base.Dispose(disposing);
    }

    private void OnParentResize(object? sender, EventArgs args)
    {
        Reposition();
    }

    private void Reposition()
    {
        if (Parent is Control parent)
        {
            Location = new Point(
                parent.Padding.Left,
                Math.Max(0, parent.ClientSize.Height - parent.Padding.Bottom - Height));
        }
    }
}
