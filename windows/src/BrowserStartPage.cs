using System.Collections.Concurrent;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Globalization;
using System.Net.Http;
using System.Windows.Forms;

namespace Actrium.Windows;

/// <summary>
/// Safari-style start page replicating macOS StartPageView &amp; StartPageGrids:
/// - Centered column (maxWidth 900, 40dp padding)
/// - Favorites section (80dp items, 64dp rounded-16dp icon tiles, 20dp spacing)
/// - Recently Visited section (70dp items, 56dp rounded-14dp icon tiles, 16dp spacing)
/// - Empty state (muted globe glyph + "Enter a URL or drop an app" + subtitle)
/// </summary>
internal sealed class BrowserStartPage : Panel
{
    private readonly Panel column = new();
    private readonly Label favoritesHeading = Heading("Favorites");
    private readonly Label recentHeading = Heading("Recently Visited");
    private readonly Label emptyGlobe = Heading("🌐", ContentAlignment.MiddleCenter);
    private readonly Label emptyTitle = Heading("Enter a URL or drop an app", ContentAlignment.MiddleCenter);
    private readonly Label emptyHint = Heading(
        "Your favorites and recent history will appear here", ContentAlignment.MiddleCenter);
    private readonly ToolTip toolTip = new();
    private readonly ContextMenuStrip itemMenu = new();
    private readonly List<StartPageButton> favorites = [];
    private readonly List<StartPageButton> recent = [];
    private BrowserStartPageContent? content;
    private BrowserTheme theme = BrowserTheme.Light;

    public BrowserStartPage()
    {
        Dock = DockStyle.Fill;
        AutoScroll = true;
        SetStyle(ControlStyles.Selectable, true);
        TabStop = false;
        Visible = false;
        column.Controls.AddRange([favoritesHeading, recentHeading, emptyGlobe, emptyTitle, emptyHint]);
        Controls.Add(column);
    }

    public event Action<string>? Navigate;
    public event Action<string>? OpenInNewTab;
    public event Action<string>? OpenInNewWindow;
    public event Action<string>? OpenInNewTabGroup;
    public event Action<string, Guid>? OpenInTabGroup;
    public event Action<string, bool>? DeleteItem;
    public Func<IReadOnlyList<BrowserTabGroupHeader>>? GetTabGroups { get; set; }

    public void SetContent(BrowserStartPageContent page)
    {
        if (content is { } current && current.Favorites.SequenceEqual(page.Favorites)
            && current.Recent.SequenceEqual(page.Recent))
            return;

        content = page;
        SuspendLayout();
        Populate(favorites, page.Favorites, isFavorite: true);
        Populate(recent, page.Recent, isFavorite: false);
        favoritesHeading.Visible = favorites.Count > 0;
        recentHeading.Visible = recent.Count > 0;
        emptyGlobe.Visible = emptyTitle.Visible = emptyHint.Visible = page.IsEmpty;
        AutoScrollPosition = Point.Empty;
        ResumeLayout(performLayout: false);
        PerformLayout();
    }

    public void ApplyTheme(BrowserTheme value)
    {
        theme = value;
        BackColor = column.BackColor = theme.PageBackground;
        favoritesHeading.ForeColor = theme.BarForeground;
        recentHeading.ForeColor = theme.BarForeground;
        emptyGlobe.ForeColor = Color.FromArgb(76, theme.BarForegroundMuted);
        emptyTitle.ForeColor = theme.BarForegroundMuted;
        emptyHint.ForeColor = Color.FromArgb(190, theme.BarForegroundMuted);
        foreach (var card in favorites.Concat(recent))
            card.ApplyTheme(theme);
        PerformLayout();
    }

    protected override void OnLayout(LayoutEventArgs args)
    {
        base.OnLayout(args);
        if (content is not { } page)
            return;

        var horizontalPadding = Scale(40);
        var width = Math.Clamp(ClientSize.Width - horizontalPadding * 2, 1, Scale(900));
        var y = 0;
        if (page.IsEmpty)
        {
            y = Scale(120);
            emptyGlobe.Font = BrowserThemeManager.Instance.GetFont("Segoe UI Emoji", 44, DeviceDpi);
            emptyGlobe.SetBounds(0, y, width, Scale(76));
            y += Scale(76 + 16);

            emptyTitle.Font = BrowserThemeManager.Instance.GetFont(BrowserTheme.UiFontFamily, 12, DeviceDpi);
            emptyTitle.SetBounds(0, y, width, Scale(26));
            y += Scale(26 + 8);

            emptyHint.Font = BrowserThemeManager.Instance.GetFont(BrowserTheme.UiFontFamily, 10, DeviceDpi);
            emptyHint.SetBounds(0, y, width, Scale(22));
            y += Scale(22 + 120);
        }
        else
        {
            y = LayoutSection(favoritesHeading, favorites, width, y, cellWidth: 80, cellHeight: 102, spacing: 20);
            y = LayoutSection(recentHeading, recent, width, y, cellWidth: 70, cellHeight: 92, spacing: 16);
        }
        column.SetBounds(Math.Max(0, (ClientSize.Width - width) / 2), Scale(40) + AutoScrollPosition.Y, width, y);
    }

    private int LayoutSection(
        Label title,
        List<StartPageButton> cards,
        int width,
        int top,
        int cellWidth,
        int cellHeight,
        int spacing)
    {
        if (cards.Count == 0)
            return top;

        title.Font = new Font(BrowserThemeManager.Instance.GetFont(BrowserTheme.UiFontFamily, 15, DeviceDpi), FontStyle.Bold);
        title.SetBounds(0, top, width, Scale(28));
        var y = top + Scale(28 + 16);
        var spacingPx = Scale(spacing);
        var cellW = Scale(cellWidth);
        var cellH = Scale(cellHeight);
        var stepX = cellW + spacingPx;
        var stepY = cellH + spacingPx;
        var columns = Math.Max(1, (width + spacingPx) / stepX);
        for (var index = 0; index < cards.Count; index++)
        {
            cards[index].SetBounds(
                (index % columns) * stepX,
                y + (index / columns) * stepY,
                Math.Min(width, cellW),
                cellH);
        }
        var rows = (cards.Count - 1) / columns + 1;
        return y + rows * stepY - spacingPx + Scale(32);
    }

    private void Populate(List<StartPageButton> cards, IReadOnlyList<BrowserStartPageItem> items, bool isFavorite)
    {
        foreach (var card in cards)
        {
            toolTip.SetToolTip(card, null);
            card.Dispose();
        }
        cards.Clear();
        foreach (var item in items.Take(16))
        {
            var card = new StartPageButton(item, isFavorite);
            card.ApplyTheme(theme);
            card.MouseUp += (_, args) =>
            {
                if (args.Button == MouseButtons.Left && card.ClientRectangle.Contains(args.Location))
                    Navigate?.Invoke(item.Address);
                else if (args.Button == MouseButtons.Right)
                    ShowItemContextMenu(card, args.Location, item, isFavorite);
            };
            toolTip.SetToolTip(card, item.Title);
            cards.Add(card);
            column.Controls.Add(card);
        }
    }

    private static Label Heading(string text, ContentAlignment alignment = ContentAlignment.MiddleLeft) =>
        new() { Text = text, TextAlign = alignment, AutoEllipsis = true };

    private int Scale(int value) => BrowserTheme.Metrics.Scale(value, DeviceDpi);

    private void ShowItemContextMenu(Control anchor, Point location, BrowserStartPageItem item, bool isFavorite)
    {
        itemMenu.Items.Clear();

        itemMenu.Items.Add("Open in New Tab", null, (_, _) => OpenInNewTab?.Invoke(item.Address));
        itemMenu.Items.Add("Open in New Window", null, (_, _) => OpenInNewWindow?.Invoke(item.Address));

        var groupMenu = new ToolStripMenuItem("Open in Tab Group");
        groupMenu.DropDownItems.Add("New Tab Group", null, (_, _) => OpenInNewTabGroup?.Invoke(item.Address));
        groupMenu.DropDownItems.Add(new ToolStripSeparator());
        var allGroupsHeader = new ToolStripMenuItem("All Tab Groups") { Enabled = false };
        groupMenu.DropDownItems.Add(allGroupsHeader);
        groupMenu.DropDownItems.Add(new ToolStripSeparator());

        var existingGroups = GetTabGroups?.Invoke() ?? [];
        if (existingGroups.Count == 0)
        {
            groupMenu.DropDownItems.Add(new ToolStripMenuItem("No Tab Groups") { Enabled = false });
        }
        else
        {
            foreach (var group in existingGroups)
            {
                var label = string.IsNullOrEmpty(group.Name)
                    ? BrowserTabGroupColors.DisplayName(group.Color)
                    : group.Name;
                var gid = group.Id;
                groupMenu.DropDownItems.Add(label, null, (_, _) => OpenInTabGroup?.Invoke(item.Address, gid));
            }
        }
        itemMenu.Items.Add(groupMenu);

        itemMenu.Items.Add(new ToolStripSeparator());
        itemMenu.Items.Add("Copy Address", null, (_, _) =>
        {
            if (!string.IsNullOrEmpty(item.Address))
                Clipboard.SetText(item.Address);
        });
        itemMenu.Items.Add("Delete", null, (_, _) => DeleteItem?.Invoke(item.Address, isFavorite));

        itemMenu.Show(anchor, location);
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
        {
            toolTip.Dispose();
            itemMenu.Dispose();
        }
        base.Dispose(disposing);
    }

    private sealed class StartPageButton : Control
    {
        private const int MaxFaviconBytes = 256 * 1024;
        private const int MaxFaviconDimension = 64;
        private const int MaxSourcePixelCount = 2048 * 2048;
        private const int MaxCacheEntries = 64;

        private static readonly HttpClient FaviconHttp = new() { Timeout = TimeSpan.FromSeconds(4) };
        private static readonly object CacheLock = new();
        private static readonly Dictionary<string, LinkedListNode<(string Key, Bitmap Image)>> CacheMap =
            new(StringComparer.OrdinalIgnoreCase);
        private static readonly LinkedList<(string Key, Bitmap Image)> CacheLru = new();

        private readonly BrowserStartPageItem item;
        private readonly bool isFavorite;
        private BrowserTheme theme = BrowserTheme.Light;
        private Bitmap? favicon;
        private bool hovered;

        public StartPageButton(BrowserStartPageItem item, bool isFavorite)
        {
            this.item = item;
            this.isFavorite = isFavorite;
            LoadFaviconAsync();
        }

        private static Bitmap? TryGetCachedClone(string origin)
        {
            lock (CacheLock)
            {
                if (!CacheMap.TryGetValue(origin, out var node))
                    return null;
                CacheLru.Remove(node);
                CacheLru.AddFirst(node);
                return new Bitmap(node.Value.Image);
            }
        }

        private static Bitmap CacheAndClone(string origin, Bitmap decoded)
        {
            lock (CacheLock)
            {
                if (CacheMap.TryGetValue(origin, out var existing))
                {
                    CacheLru.Remove(existing);
                    existing.Value.Image.Dispose();
                    CacheMap.Remove(origin);
                }

                var node = CacheLru.AddFirst((origin, decoded));
                CacheMap[origin] = node;

                while (CacheLru.Count > MaxCacheEntries && CacheLru.Last is { } oldest)
                {
                    CacheLru.RemoveLast();
                    CacheMap.Remove(oldest.Value.Key);
                    oldest.Value.Image.Dispose();
                }

                return new Bitmap(decoded);
            }
        }

        private static Bitmap? ResizeBounded(Image source)
        {
            if (source.Width <= 0 || source.Height <= 0
                || (long)source.Width * source.Height > MaxSourcePixelCount)
                return null;
            var scale = Math.Min(1.0, Math.Min((double)MaxFaviconDimension / source.Width, (double)MaxFaviconDimension / source.Height));
            var w = Math.Max(1, (int)Math.Round(source.Width * scale));
            var h = Math.Max(1, (int)Math.Round(source.Height * scale));
            var resized = new Bitmap(w, h);
            using var g = Graphics.FromImage(resized);
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.DrawImage(source, 0, 0, w, h);
            return resized;
        }

        private void LoadFaviconAsync()
        {
            if (!Uri.TryCreate(item.Address, UriKind.Absolute, out var uri)
                || (uri.Scheme != Uri.UriSchemeHttp && uri.Scheme != Uri.UriSchemeHttps)
                || string.IsNullOrEmpty(uri.Host))
                return;

            var origin = uri.GetLeftPart(UriPartial.Authority);
            if (TryGetCachedClone(origin) is { } cached)
            {
                favicon = cached;
                return;
            }

            var faviconUrl = $"{origin}/favicon.ico";
            _ = Task.Run(async () =>
            {
                Bitmap? decoded = null;
                try
                {
                    using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(4));
                    using var response = await FaviconHttp
                        .GetAsync(faviconUrl, HttpCompletionOption.ResponseHeadersRead, cts.Token)
                        .ConfigureAwait(false);
                    if (!response.IsSuccessStatusCode)
                        return;
                    if (response.Content.Headers.ContentLength is { } len && len > MaxFaviconBytes)
                        return;

                    await using var stream = await response.Content.ReadAsStreamAsync(cts.Token).ConfigureAwait(false);
                    using var ms = new MemoryStream();
                    var buffer = new byte[8192];
                    int read;
                    while ((read = await stream.ReadAsync(buffer, cts.Token).ConfigureAwait(false)) > 0)
                    {
                        if (ms.Length + read > MaxFaviconBytes)
                            return;
                        ms.Write(buffer, 0, read);
                    }

                    if (ms.Length == 0)
                        return;

                    ms.Position = 0;
                    try
                    {
                        using var img = Image.FromStream(ms, useEmbeddedColorManagement: false, validateImageData: false);
                        decoded = ResizeBounded(img);
                    }
                    catch
                    {
                        ms.Position = 0;
                        using var ico = new Icon(ms, MaxFaviconDimension, MaxFaviconDimension);
                        using var raw = ico.ToBitmap();
                        decoded = ResizeBounded(raw);
                    }
                }
                catch
                {
                    // Do not cache transient failures so future loads can retry.
                    return;
                }

                if (decoded is null)
                    return;

                var clone = CacheAndClone(origin, decoded);
                if (!IsDisposed && IsHandleCreated)
                {
                    try
                    {
                        BeginInvoke(() =>
                        {
                            if (!IsDisposed)
                            {
                                favicon?.Dispose();
                                favicon = clone;
                                Invalidate();
                            }
                            else
                            {
                                clone.Dispose();
                            }
                        });
                    }
                    catch
                    {
                        clone.Dispose();
                    }
                }
                else
                {
                    clone.Dispose();
                }
            });
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                favicon?.Dispose();
                favicon = null;
            }
            base.Dispose(disposing);
        }

        public void ApplyTheme(BrowserTheme value)
        {
            theme = value;
            AccessibleName = item.Title;
            Cursor = Cursors.Hand;
            BackColor = theme.PageBackground;
            SetStyle(ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer
                | ControlStyles.AllPaintingInWmPaint | ControlStyles.ResizeRedraw, true);
            Invalidate();
        }

        protected override void OnMouseEnter(EventArgs e)
        {
            base.OnMouseEnter(e);
            hovered = true;
            Invalidate();
        }

        protected override void OnMouseLeave(EventArgs e)
        {
            base.OnMouseLeave(e);
            hovered = false;
            Invalidate();
        }

        protected override void OnPaint(PaintEventArgs args)
        {
            base.OnPaint(args);
            args.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using var bg = new SolidBrush(theme.PageBackground);
            args.Graphics.FillRectangle(bg, ClientRectangle);

            var dpi = DeviceDpi;
            var iconSize = Math.Min(ClientSize.Width, BrowserTheme.Metrics.Scale(isFavorite ? 64 : 56, dpi));
            var cornerRadius = BrowserTheme.Metrics.Scale(isFavorite ? 16 : 14, dpi);
            var iconRect = new Rectangle((ClientSize.Width - iconSize) / 2, 0, iconSize, iconSize);

            // Light plate matching macOS StartPageSiteIcon (0.95 white in light, 0.20 in dark).
            var plateColor = theme.IsDark
                ? (hovered ? Color.FromArgb(64, 64, 68) : Color.FromArgb(51, 51, 54))
                : (hovered ? Color.FromArgb(232, 234, 238) : Color.FromArgb(242, 242, 245));

            using (var path = RoundedRect(iconRect, cornerRadius))
            using (var plateBrush = new SolidBrush(plateColor))
            {
                args.Graphics.FillPath(plateBrush, path);
            }

            if (favicon is { } siteIcon)
            {
                var side = (int)Math.Round(iconSize * 0.62);
                var drawRect = new Rectangle(
                    iconRect.Left + (iconRect.Width - side) / 2,
                    iconRect.Top + (iconRect.Height - side) / 2,
                    side,
                    side);
                args.Graphics.InterpolationMode = InterpolationMode.HighQualityBicubic;
                args.Graphics.DrawImage(siteIcon, drawRect);
            }
            else
            {
                var initial = item.Label.Length == 0 ? "?" : StringInfo.GetNextTextElement(item.Label).ToUpperInvariant();
                var initialPt = isFavorite ? 20f : 17f;
                TextRenderer.DrawText(
                    args.Graphics,
                    initial,
                    BrowserThemeManager.Instance.GetFont(BrowserTheme.UiFontFamily, initialPt, dpi),
                    iconRect,
                    theme.BarForeground,
                    TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix | TextFormatFlags.SingleLine);
            }

            var gap = BrowserTheme.Metrics.Scale(isFavorite ? 8 : 6, dpi);
            var labelFont = BrowserThemeManager.Instance.GetFont(BrowserTheme.UiFontFamily, 8.5f, dpi);
            var maxTwoLinesHeight = labelFont.Height * 2;
            var labelTop = iconRect.Bottom + gap;
            var labelHeight = Math.Max(0, Math.Min(ClientSize.Height - labelTop, maxTwoLinesHeight));
            var labelRect = new Rectangle(0, labelTop, ClientSize.Width, labelHeight);
            var labelFlags = TextFormatFlags.HorizontalCenter
                | TextFormatFlags.Top
                | TextFormatFlags.WordBreak
                | TextFormatFlags.EndEllipsis
                | TextFormatFlags.NoPrefix;
            TextRenderer.DrawText(
                args.Graphics,
                item.Label,
                labelFont,
                labelRect,
                theme.BarForeground,
                labelFlags);
        }

        private static GraphicsPath RoundedRect(Rectangle bounds, int radius)
        {
            var d = Math.Min(radius * 2, Math.Min(bounds.Width, bounds.Height));
            var path = new GraphicsPath();
            if (d <= 0)
            {
                path.AddRectangle(bounds);
                return path;
            }
            path.AddArc(bounds.Left, bounds.Top, d, d, 180, 90);
            path.AddArc(bounds.Right - d, bounds.Top, d, d, 270, 90);
            path.AddArc(bounds.Right - d, bounds.Bottom - d, d, d, 0, 90);
            path.AddArc(bounds.Left, bounds.Bottom - d, d, d, 90, 90);
            path.CloseFigure();
            return path;
        }
    }
}
