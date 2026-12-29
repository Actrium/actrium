using System.Drawing;
using Microsoft.Web.WebView2.WinForms;

namespace Actrium.Windows;

internal sealed class BrowserTab : IDisposable
{
    private Image? favicon;
    private Image? snapshot;
    private CancellationTokenSource? realmNavigation;
    private TaskCompletionSource? navigationFinished;

    public BrowserTab(Guid? id = null)
    {
        Id = id ?? Guid.NewGuid();
    }

    public Guid Id { get; }

    public Guid? GroupId { get; set; }

    public WebView2 WebView { get; private set; } = new() { Dock = DockStyle.Fill };
    public TabInitializationError? InitializationError { get; private set; }

    public void FailInitialization(string message, Action? onRetry)
    {
        WebView.Dispose();
        WebView = new WebView2 { Dock = DockStyle.Fill, Visible = false };
        InitializationError = new TabInitializationError(message, onRetry);
        WebView.Controls.Add(InitializationError);
    }

    public void BeginRetry()
    {
        InitializationError?.Dispose();
        InitializationError = null;
    }

    public string? InitialAddress { get; set; }
    public HostMessageBridge? HostMessageBridge { get; set; }

    public CancellationTokenSource? RealmNavigation
    {
        get => realmNavigation;
        set
        {
            realmNavigation = value;
            if (value is not null)
                return;
            navigationFinished?.TrySetResult();
            navigationFinished = null;
        }
    }

    // Only a renderer failure during navigation needs to wait for the outcome.
    public Task? PendingNavigation
    {
        get
        {
            if (realmNavigation is null)
                return null;
            navigationFinished ??= new(TaskCreationOptions.RunContinuationsAsynchronously);
            return navigationFinished.Task;
        }
    }

    public PendingRealmInput? PendingRealmInput { get; set; }
    public string? PendingDiscoveryAddress { get; set; }
    public string? PendingRealmAddress => PendingRealmInput?.DisplayAddress ?? PendingDiscoveryAddress;
    public string? ActrOpenError { get; set; }
    private ActrTabSession? actrContent;
    public ActrTabSession? ActrContent
    {
        get => actrContent;
        set
        {
            if (actrContent == value) return;
            BadgeMonitor?.Dispose();
            BadgeMonitor = null;
            actrContent = value;
        }
    }

    public ActrBadgeMonitor? BadgeMonitor { get; set; }
    public BrowserTabSecurityState WebVerdict { get; set; }

    public bool IsUnavailable => IsShowingErrorPage || InitializationError is not null;

    public bool CanRetryInitialization => InitializationError is not null && !IsShowingStartPage
        && RendererPresentation is null;

    public bool ShowsAddressSecurity => !IsUnavailable && !IsShowingStartPage && LibraryContent is null
        && ActrContent is { Package: not null };

    public BrowserTabSecurityState SecurityState
    {
        get
        {
            if (IsUnavailable)
            {
                var failedActr = ActrOpenError is not null || ActrContent is not null
                    || (InitialAddress is not null && ActrAddressInput.IsActrInput(InitialAddress));
                return failedActr ? BrowserTabSecurityState.Unknown : BrowserTabSecurityState.Unavailable;
            }
            if (PendingRealmAddress is not null)
                return BrowserTabSecurityState.Unknown;
            if (IsShowingStartPage || LibraryContent is not null || ActrContent is { Package: null })
                return BrowserTabSecurityState.Trusted;
            if (ActrContent is not null)
                return BadgeMonitor?.State ?? BrowserTabSecurityState.Unknown;
            return TabSecurity.Web(Address, WebVerdict);
        }
    }
    public BrowserLibrarySession? LibraryContent { get; set; }
    public IActrTabPresentation? RendererPresentation => LibraryContent?.Presentation ?? ActrContent?.Presentation;
    public long ActrGeneration { get; set; }
    public bool RetriedActrRenderer { get; set; }

    public string Title { get; set; } = "Start Page";

    public string Address { get; set; } = NavigationPolicy.HomeAddress;

    public bool IsShowingStartPage { get; set; }

    public int HistoryPageIndex { get; set; }

    public bool IsLoading { get; set; }
    public bool IsNavigating => IsLoading || PendingRealmAddress is not null;

    public bool IsShowingErrorPage { get; set; }
    private ulong? webNavigationId;
    public ulong? WebNavigationId
    {
        get => webNavigationId;
        set
        {
            webNavigationId = value;
            WebVerdict = BrowserTabSecurityState.Unknown;
        }
    }

    /// <summary>
    /// Set immediately before NavigateToString delivers an app-generated
    /// document (internal pages, error pages). NavigationStarting consumes
    /// the flag so that exactly one generated-document navigation may pass
    /// the address allow-list; see NavigationPolicy.IsGeneratedDocumentUri.
    /// </summary>
    public bool HasPendingGeneratedDocument { get; set; }

    /// <summary>
    /// Cached favicon painted in the tab strip. Replacing it disposes the
    /// previous image. Closing the tab disposes the last image.
    /// </summary>
    public Image? Favicon
    {
        get => favicon;
        set
        {
            if (ReferenceEquals(favicon, value))
            {
                return;
            }

            favicon?.Dispose();
            favicon = value;
        }
    }

    /// <summary>
    /// Last-seen page snapshot painted by the tab overview, captured on tab
    /// deactivation and refreshed for the active tab at overview open; null
    /// falls back to the themed placeholder card. Ownership matches
    /// <see cref="Favicon"/>: replacing disposes the previous bitmap and
    /// Dispose releases the last one with the tab.
    /// </summary>
    public Image? Snapshot
    {
        get => snapshot;
        set
        {
            if (ReferenceEquals(snapshot, value))
            {
                return;
            }

            snapshot?.Dispose();
            snapshot = value;
        }
    }

    public string DisplayTitle
    {
        get
        {
            var defaultTitle = BrowserStrings.Get("tab.defaultTitle");
            if (!string.IsNullOrWhiteSpace(Title) && Title != defaultTitle)
                return Title;
            if (InitializationError is null || IsShowingStartPage ||
                !Uri.TryCreate(InitialAddress ?? Address, UriKind.Absolute, out var uri))
                return defaultTitle;

            // Never expose credentials, query strings or full local paths in a tab title.
            if (uri.IsFile)
                return Path.GetFileName(uri.LocalPath) is { Length: > 0 } name ? name : defaultTitle;
            return uri.Host.Length > 0 ? uri.Host : defaultTitle;
        }
    }

    public void CancelRealmNavigation()
    {
        // Before WebView2 attaches there is no cancellation token yet. Discard
        // the queued Realm input too, so initialization cannot restart it.
        if (PendingRealmAddress is not null && InitialAddress is not null && ActrAddressInput.IsActrInput(InitialAddress))
            InitialAddress = NavigationPolicy.IsHomeAddress(Address) ? null : Address;
        var navigation = RealmNavigation;
        RealmNavigation = null;
        PendingRealmInput = null;
        PendingDiscoveryAddress = null;
        navigation?.Cancel();
    }

    public void Dispose()
    {
        CancelRealmNavigation();
        CloseLibrary();
        var content = ActrContent;
        ActrContent = null;
        content?.Dispose();
        WebView.Dispose();
        Favicon = null;
        Snapshot = null;
    }

    public void CloseLibrary()
    {
        if (LibraryContent is not { } library)
            return;
        LibraryContent = null;
        library.Presentation.SetActive(false);
        library.Dispose();
    }
}

// The error surface must work before a WebView2 controller exists.
internal sealed class TabInitializationError : TableLayoutPanel
{
    private readonly Button? retry;

    public TabInitializationError(string message, Action? onRetry)
    {
        Dock = DockStyle.Fill;
        ColumnCount = 1;
        RowCount = onRetry is null ? 1 : 2;
        RowStyles.Add(new RowStyle(SizeType.Percent, 100));
        Controls.Add(new Label
        {
            Text = message, AutoSize = true, UseMnemonic = false,
            Anchor = onRetry is null ? AnchorStyles.None : AnchorStyles.Bottom,
        });
        if (onRetry is not null)
        {
            RowStyles.Add(new RowStyle(SizeType.Percent, 100));
            retry = new Button
            {
                Text = BrowserStrings.Get("tab.retry"), AutoSize = true,
                Anchor = AnchorStyles.Top, FlatStyle = FlatStyle.Flat,
            };
            retry.Click += (_, _) => onRetry();
            Controls.Add(retry);
        }
        ApplyTheme(BrowserThemeManager.Instance.Current);
    }

    public void ApplyTheme(BrowserTheme theme)
    {
        BackColor = theme.PageBackground;
        ForeColor = theme.BarForeground;
        Font = BrowserThemeManager.Instance.GetUiFont(DeviceDpi);
        if (retry is null)
            return;
        retry.BackColor = theme.InputBackground;
        retry.ForeColor = theme.InputForeground;
        retry.FlatAppearance.BorderColor = theme.Border;
        retry.FlatAppearance.MouseOverBackColor = theme.ControlHover;
        retry.FlatAppearance.MouseDownBackColor = theme.ControlPressed;
    }
}
