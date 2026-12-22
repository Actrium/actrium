using System.Drawing;
using Microsoft.Web.WebView2.WinForms;

namespace Actrium.Windows;

internal sealed class BrowserTab : IDisposable
{
    private Image? favicon;
    private Image? snapshot;

    public BrowserTab(Guid? id = null)
    {
        Id = id ?? Guid.NewGuid();
    }

    public Guid Id { get; }

    public Guid? GroupId { get; set; }

    public WebView2 WebView { get; private set; } = new() { Dock = DockStyle.Fill };
    public Control? InitializationError { get; private set; }

    public void FailInitialization(Action onRetry)
    {
        WebView.Dispose();
        WebView = new WebView2 { Dock = DockStyle.Fill, Visible = false };
        // Use ordinary WinForms controls, so retry never depends on a working browser runtime.
        var panel = new TableLayoutPanel { Dock = DockStyle.Fill, RowCount = 2, ColumnCount = 1 };
        panel.RowStyles.Add(new RowStyle(SizeType.Percent, 50));
        panel.RowStyles.Add(new RowStyle(SizeType.Percent, 50));
        panel.Controls.Add(new Label
        {
            Text = BrowserStrings.Get("tab.initializationFailed"), AutoSize = true, Anchor = AnchorStyles.Bottom,
        });
        var retry = new Button { Text = BrowserStrings.Get("tab.retry"), AutoSize = true, Anchor = AnchorStyles.Top };
        retry.Click += (_, _) => onRetry();
        panel.Controls.Add(retry);
        InitializationError = panel;
        WebView.Controls.Add(panel);
    }

    public void BeginRetry()
    {
        InitializationError?.Dispose();
        InitializationError = null;
    }

    public string? InitialAddress { get; set; }
    public HostMessageBridge? HostMessageBridge { get; set; }
    public CancellationTokenSource? RealmNavigation { get; set; }
    public string? PendingRealmAddress { get; set; }
    public string? ActrOpenError { get; set; }
    public ActrTabSession? ActrContent { get; set; }
    public BrowserLibrarySession? LibraryContent { get; set; }
    public IActrTabPresentation? RendererPresentation => LibraryContent?.Presentation ?? ActrContent?.Presentation;
    public long ActrGeneration { get; set; }
    public bool RetriedActrRenderer { get; set; }

    public string Title { get; set; } = "New Tab";

    public string Address { get; set; } = NavigationPolicy.HomeAddress;

    public bool IsShowingStartPage { get; set; }

    public int HistoryPageIndex { get; set; }

    public bool IsLoading { get; set; }
    public bool IsNavigating => IsLoading || PendingRealmAddress is not null;

    public bool IsShowingErrorPage { get; set; }
    public ulong? WebNavigationId { get; set; }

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

    public string DisplayTitle => string.IsNullOrWhiteSpace(Title) ? "New Tab" : Title;

    public void CancelRealmNavigation()
    {
        // Before WebView2 attaches there is no cancellation token yet. Discard
        // the queued Realm input too, so initialization cannot restart it.
        if (PendingRealmAddress is not null && InitialAddress is not null && ActrAddressInput.IsActrInput(InitialAddress))
            InitialAddress = NavigationPolicy.IsHomeAddress(Address) ? null : Address;
        var navigation = RealmNavigation;
        RealmNavigation = null;
        PendingRealmAddress = null;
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
