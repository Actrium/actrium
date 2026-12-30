using System.Drawing;
using System.Drawing.Drawing2D;
using System.Windows.Forms;

namespace Actrium.Windows;

/// <summary>
/// Tab overview surface, replicating the macOS Overview canvas: a grid of
/// white, rounded, shadowed page cards — each keeping the browsing viewport's
/// aspect ratio with a floating title bar (circular close icon + title) above
/// it — plus a trailing "+" card with a large plus glyph. A tab without a
/// cached snapshot renders as a plain card body. Left click focuses the tab,
/// the close icon or a middle click closes it, and the "+" card opens a new
/// tab. Grid geometry comes from BrowserTabOverviewPolicy; MainForm owns
/// visibility, the z-order above the WebView2 child HWND and the
/// Ctrl+Shift+A / Escape wiring.
/// </summary>
internal sealed class BrowserTabOverviewPanel : UserControl
{
    private const int CardCornerRadiusBase = 10;

    // Card plates are white in both appearances (macOS design decision), so
    // the inks that draw inside a card stay fixed and dark. The floating
    // title sits above the card on the overview's window background, so it
    // follows the theme's foreground instead.
    private static readonly Color CardFill = Color.White;
    private static readonly Color CloseInk = Color.FromArgb(160, 110, 114, 120);
    private static readonly Color PlusInk = Color.FromArgb(36, 36, 36);

    private readonly List<BrowserTabOverviewCard> allCards = [];
    private readonly List<BrowserTabOverviewCard> cards = [];
    private readonly TextBox searchBox;
    private Rectangle searchCapsuleBounds;
    private IReadOnlyList<Rectangle> cardRects = [];
    private BrowserTheme theme = BrowserTheme.Light;
    private Font titleFont;
    private int scrollOffset;

    public event EventHandler? NewTabRequested;
    public event EventHandler<BrowserTabRequestedEventArgs>? TabSelected;
    public event EventHandler<BrowserTabRequestedEventArgs>? TabCloseRequested;

    public BrowserTabOverviewPanel()
    {
        AutoScaleMode = AutoScaleMode.Dpi;
        Dock = DockStyle.Fill;
        SetStyle(
            ControlStyles.AllPaintingInWmPaint
            | ControlStyles.OptimizedDoubleBuffer
            | ControlStyles.ResizeRedraw
            | ControlStyles.UserPaint,
            true);
        titleFont = BrowserThemeManager.Instance.GetFont(BrowserTheme.UiFontFamily, 12f, DeviceDpi);
        BackColor = theme.WindowBackground;

        searchBox = new TextBox
        {
            BorderStyle = BorderStyle.None,
            PlaceholderText = BrowserStrings.Get("overview.searchPlaceholder"),
            TabStop = true,
        };
        searchBox.TextChanged += (_, _) => ApplyFilter();
        searchBox.MouseWheel += (_, args) => OnMouseWheel(args);
        searchBox.GotFocus += (_, _) => Invalidate(searchCapsuleBounds);
        searchBox.LostFocus += (_, _) =>
        {
            Invalidate(searchCapsuleBounds);
            RestoreSearchFocusIfOverviewActive();
        };
        Controls.Add(searchBox);
        ApplySearchBoxTheme();
        PositionSearchBox();

        // Hide only after child controls are initialized so OnVisibleChanged
        // never observes a null searchBox.
        Visible = false;
    }

    /// <summary>Applies the palette; metrics re-scale from DeviceDpi at layout time.</summary>
    public void ApplyTheme(BrowserTheme theme)
    {
        this.theme = theme;
        BackColor = theme.WindowBackground;
        titleFont = BrowserThemeManager.Instance.GetFont(BrowserTheme.UiFontFamily, 12f, DeviceDpi);
        ApplySearchBoxTheme();
        RecomputeLayout();
        Invalidate();
    }

    /// <summary>
    /// Replaces the rendered card list. Snapshot images stay owned (and
    /// disposed) by their BrowserTab; the panel only borrows them for
    /// painting, mirroring the sidebar's favicon ownership rule.
    /// </summary>
    public void UpdateCards(IReadOnlyList<BrowserTabOverviewCard> cards)
    {
        allCards.Clear();
        allCards.AddRange(cards);
        ApplyFilter();
    }

    private bool ShowNewTabCard => string.IsNullOrWhiteSpace(searchBox.Text);

    /// <summary>Total cell count: matching tab cards plus the trailing "+" card when not filtering.</summary>
    private int CellCount => cards.Count + (ShowNewTabCard ? 1 : 0);

    private int Dpi => DeviceDpi;

    /// <summary>Reserved header band above the scrollable card grid for the search capsule.</summary>
    private int SearchHeaderHeight => BrowserTheme.Metrics.Scale(46, Dpi);

    private int ContentHeight =>
        BrowserTabOverviewPolicy.ContentHeight(ClientSize.Width, ClientSize.Height, CellCount, Dpi);

    private int MaxScrollOffset =>
        Math.Max(0, ContentHeight - Math.Max(0, ClientSize.Height - SearchHeaderHeight));

    private void ApplyFilter()
    {
        var query = searchBox.Text.Trim();
        cards.Clear();
        if (string.IsNullOrEmpty(query))
        {
            cards.AddRange(allCards);
        }
        else
        {
            foreach (var card in allCards)
            {
                if (card.Title.Contains(query, StringComparison.OrdinalIgnoreCase))
                {
                    cards.Add(card);
                }
            }
        }

        RecomputeLayout();
        Invalidate();
    }

    private void ApplySearchBoxTheme()
    {
        searchBox.Font = BrowserThemeManager.Instance.GetFont(BrowserTheme.UiFontFamily, 10f, DeviceDpi);
        searchBox.BackColor = theme.InputBackground;
        searchBox.ForeColor = theme.InputForeground;
    }

    private void PositionSearchBox()
    {
        var margin = BrowserTheme.Metrics.Scale(10, Dpi);
        var capsuleWidth = BrowserTheme.Metrics.Scale(196, Dpi);
        var capsuleHeight = BrowserTheme.Metrics.Scale(30, Dpi);
        var left = Math.Max(margin, ClientSize.Width - capsuleWidth - margin);
        searchCapsuleBounds = new Rectangle(left, margin, capsuleWidth, capsuleHeight);

        var iconSpace = BrowserTheme.Metrics.Scale(28, Dpi);
        var rightPad = BrowserTheme.Metrics.Scale(12, Dpi);
        var boxHeight = searchBox.PreferredHeight;
        var boxTop = searchCapsuleBounds.Top + Math.Max(0, (capsuleHeight - boxHeight) / 2);
        searchBox.Bounds = new Rectangle(
            searchCapsuleBounds.Left + iconSpace,
            boxTop,
            Math.Max(20, capsuleWidth - iconSpace - rightPad),
            boxHeight);
    }

    private void RestoreSearchFocusIfOverviewActive()
    {
        if (!Visible || IsDisposed || !IsHandleCreated)
            return;

        BeginInvoke(() =>
        {
            if (!Visible || IsDisposed || searchBox.Focused)
                return;
            // Keep search active in overview without fighting another focused TextBox (e.g. address bar).
            if (FindForm()?.ActiveControl is not TextBox)
            {
                searchBox.Focus();
            }
        });
    }

    protected override void OnVisibleChanged(EventArgs args)
    {
        base.OnVisibleChanged(args);
        if (Visible)
        {
            PositionSearchBox();
            RestoreSearchFocusIfOverviewActive();
        }
        else if (!string.IsNullOrEmpty(searchBox.Text))
        {
            searchBox.Text = string.Empty;
        }
    }

    protected override void OnGotFocus(EventArgs args)
    {
        base.OnGotFocus(args);
        if (Visible && !searchBox.Focused)
        {
            searchBox.Focus();
        }
    }

    protected override void OnPaint(PaintEventArgs args)
    {
        base.OnPaint(args);
        args.Graphics.Clear(theme.WindowBackground);
        args.Graphics.SmoothingMode = SmoothingMode.AntiAlias;

        var titleBarSpan = BrowserTabOverviewPolicy.TitleBarHeight(Dpi)
            + BrowserTabOverviewPolicy.TitleBarGap(Dpi);

        var gridClip = new Rectangle(
            0,
            SearchHeaderHeight,
            ClientSize.Width,
            Math.Max(0, ClientSize.Height - SearchHeaderHeight));
        var paintState = args.Graphics.Save();
        args.Graphics.SetClip(gridClip, CombineMode.Intersect);

        for (var cellIndex = 0; cellIndex < cardRects.Count; cellIndex++)
        {
            var cellBounds = GetCellBounds(cellIndex);
            // The floating title bar lives above the card body, so cull on the
            // union of both rather than the body alone.
            var union = Rectangle.FromLTRB(
                cellBounds.Left,
                cellBounds.Top - titleBarSpan,
                cellBounds.Right,
                cellBounds.Bottom);
            if (union.Bottom < Math.Max(args.ClipRectangle.Top, gridClip.Top)
                || union.Top > args.ClipRectangle.Bottom)
            {
                continue;
            }

            if (cellIndex < cards.Count)
            {
                DrawTabCard(args.Graphics, cards[cellIndex], cellBounds);
            }
            else if (ShowNewTabCard)
            {
                DrawNewTabCard(args.Graphics, cellBounds);
            }
        }

        args.Graphics.Restore(paintState);
        DrawSearchCapsule(args.Graphics);
    }

    private void DrawSearchCapsule(Graphics graphics)
    {
        if (searchCapsuleBounds.Width <= 0 || searchCapsuleBounds.Height <= 0)
            return;

        var radius = searchCapsuleBounds.Height / 2;
        using var path = RoundedPath(searchCapsuleBounds, radius);
        using (var fill = new SolidBrush(theme.InputBackground))
        {
            graphics.FillPath(fill, path);
        }

        var borderColor = searchBox.Focused
            ? Color.FromArgb(191, 0, 122, 255)
            : CardBorderColor;
        var borderWidth = searchBox.Focused
            ? BrowserTheme.Metrics.Scale(2, Dpi)
            : 1f;
        using (var pen = new Pen(borderColor, borderWidth))
        {
            graphics.DrawPath(pen, path);
        }

        // Magnifying glass icon on the left side of the capsule.
        var iconSize = BrowserTheme.Metrics.Scale(11, Dpi);
        var iconX = searchCapsuleBounds.Left + BrowserTheme.Metrics.Scale(11, Dpi);
        var iconY = searchCapsuleBounds.Top + ((searchCapsuleBounds.Height - iconSize) / 2);
        var circleSize = iconSize * 0.72f;
        using var iconPen = new Pen(theme.BarForegroundMuted, Math.Max(1.2f, BrowserTheme.Metrics.Scale(1, Dpi)))
        {
            StartCap = LineCap.Round,
            EndCap = LineCap.Round,
        };
        graphics.DrawEllipse(iconPen, iconX, iconY, circleSize, circleSize);
        var handleStart = circleSize * 0.85f;
        graphics.DrawLine(
            iconPen,
            iconX + handleStart,
            iconY + handleStart,
            iconX + iconSize,
            iconY + iconSize);
    }

    private Color CardBorderColor => theme.IsDark
        ? Color.FromArgb(46, 48, 52)
        : Color.FromArgb(232, 234, 238);

    private void DrawTabCard(Graphics graphics, BrowserTabOverviewCard card, Rectangle cellBounds)
    {
        var radius = BrowserTheme.Metrics.Scale(CardCornerRadiusBase, Dpi);
        var body = (RectangleF)cellBounds;

        using (var bodyPath = RoundedPath(body, radius))
        {
            using (var fill = new SolidBrush(CardFill))
            {
                graphics.FillPath(fill, bodyPath);
            }

            var clipState = graphics.Save();
            graphics.SetClip(bodyPath, CombineMode.Intersect);
            DrawSnapshot(graphics, card, cellBounds);
            graphics.Restore(clipState);

            var strokeWidth = BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.BorderThickness, Dpi);
            using var border = new Pen(CardBorderColor, strokeWidth);
            graphics.DrawPath(border, bodyPath);
        }

        DrawTitleBar(graphics, card, cellBounds);
    }

    /// <summary>
    /// Paints the cached snapshot cover-cropped into the card body. A tab that
    /// never produced one (never deactivated, capture failed, or disposed
    /// mid-sync) leaves the white card body as the page-less placeholder.
    /// </summary>
    private void DrawSnapshot(Graphics graphics, BrowserTabOverviewCard card, Rectangle bodyBounds)
    {
        if (card.Snapshot is not { } snapshot || bodyBounds.Width <= 0 || bodyBounds.Height <= 0)
        {
            return;
        }

        try
        {
            graphics.DrawImage(
                snapshot,
                bodyBounds,
                GetCoverSourceBounds(snapshot.Size, bodyBounds.Size),
                GraphicsUnit.Pixel);
        }
        catch (ArgumentException)
        {
            // The bitmap was disposed with its closing tab between sync
            // passes: leave the white body.
        }
    }

    /// <summary>
    /// Source crop that fills the destination while preserving the source
    /// aspect ratio (center-cropped, CSS object-fit cover behavior).
    /// </summary>
    private static Rectangle GetCoverSourceBounds(Size sourceSize, Size destinationSize)
    {
        if (sourceSize.Width <= 0
            || sourceSize.Height <= 0
            || destinationSize.Width <= 0
            || destinationSize.Height <= 0)
        {
            return new Rectangle(Point.Empty, sourceSize);
        }

        var sourceAspect = (double)sourceSize.Width / sourceSize.Height;
        var destinationAspect = (double)destinationSize.Width / destinationSize.Height;
        if (sourceAspect > destinationAspect)
        {
            var cropWidth = Math.Max(1, (int)Math.Round(sourceSize.Height * destinationAspect));
            return new Rectangle((sourceSize.Width - cropWidth) / 2, 0, cropWidth, sourceSize.Height);
        }

        var cropHeight = Math.Max(1, (int)Math.Round(sourceSize.Width / destinationAspect));
        return new Rectangle(0, (sourceSize.Height - cropHeight) / 2, sourceSize.Width, cropHeight);
    }

    private void DrawTitleBar(Graphics graphics, BrowserTabOverviewCard card, Rectangle bodyBounds)
    {
        var titleHeight = BrowserTabOverviewPolicy.TitleBarHeight(Dpi);
        var gap = BrowserTabOverviewPolicy.TitleBarGap(Dpi);
        var barTop = bodyBounds.Top - titleHeight - gap;
        var padding = BrowserTheme.Metrics.Scale(8, Dpi);

        var closeBounds = GetCloseButtonBounds(bodyBounds);
        DrawCloseIcon(graphics, closeBounds);

        var iconDiameter = BrowserTheme.Metrics.Scale(14, Dpi);
        var titleLeft = closeBounds.Left + iconDiameter + BrowserTheme.Metrics.Scale(4, Dpi);
        var titleRight = bodyBounds.Right - padding;
        var titleBounds = Rectangle.FromLTRB(
            titleLeft,
            barTop,
            Math.Max(titleLeft, titleRight),
            barTop + titleHeight);
        TextRenderer.DrawText(
            graphics,
            card.Title,
            titleFont,
            titleBounds,
            theme.BarForeground,
            TextFormatFlags.Left
            | TextFormatFlags.VerticalCenter
            | TextFormatFlags.EndEllipsis
            | TextFormatFlags.NoPrefix
            | TextFormatFlags.SingleLine
            | TextFormatFlags.PreserveGraphicsClipping);
    }

    /// <summary>Circular "xmark.circle.fill" close affordance, centered in its slot.</summary>
    private void DrawCloseIcon(Graphics graphics, Rectangle slotBounds)
    {
        var diameter = BrowserTheme.Metrics.Scale(14, Dpi);
        var circle = new Rectangle(
            slotBounds.Left,
            slotBounds.Top + ((slotBounds.Height - diameter) / 2),
            diameter,
            diameter);

        using (var fill = new SolidBrush(CloseInk))
        {
            graphics.FillEllipse(fill, circle);
        }

        var inset = Math.Max(2, (int)Math.Round(diameter * 0.3));
        var cross = Rectangle.Inflate(circle, -inset, -inset);
        var strokeWidth = Math.Max(1f, BrowserTheme.Metrics.Scale(1, Dpi) * 1.4f);
        using var pen = new Pen(CardFill, strokeWidth);
        graphics.DrawLine(pen, cross.Left, cross.Top, cross.Right, cross.Bottom);
        graphics.DrawLine(pen, cross.Left, cross.Bottom, cross.Right, cross.Top);
    }

    private void DrawNewTabCard(Graphics graphics, Rectangle cellBounds)
    {
        var radius = BrowserTheme.Metrics.Scale(CardCornerRadiusBase, Dpi);
        var body = (RectangleF)cellBounds;

        using var bodyPath = RoundedPath(body, radius);
        using (var fill = new SolidBrush(CardFill))
        {
            graphics.FillPath(fill, bodyPath);
        }

        var strokeWidth = BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.BorderThickness, Dpi);
        using (var border = new Pen(CardBorderColor, strokeWidth))
        {
            graphics.DrawPath(border, bodyPath);
        }

        var centerX = cellBounds.Left + (cellBounds.Width / 2f);
        var centerY = cellBounds.Top + (cellBounds.Height / 2f);
        var armLength = BrowserTheme.Metrics.Scale(10, Dpi);
        var plusStroke = Math.Max(1f, BrowserTheme.Metrics.Scale(2, Dpi));
        using var plusPen = new Pen(PlusInk, plusStroke)
        {
            StartCap = LineCap.Round,
            EndCap = LineCap.Round,
        };
        graphics.DrawLine(plusPen, centerX - armLength, centerY, centerX + armLength, centerY);
        graphics.DrawLine(plusPen, centerX, centerY - armLength, centerX, centerY + armLength);
    }

    private static GraphicsPath RoundedPath(RectangleF bounds, int radius)
    {
        var path = new GraphicsPath();
        var diameter = Math.Min(radius * 2f, Math.Min(bounds.Width, bounds.Height));
        if (diameter <= 0)
        {
            path.AddRectangle(bounds);
            return path;
        }

        path.AddArc(bounds.Left, bounds.Top, diameter, diameter, 180, 90);
        path.AddArc(bounds.Right - diameter, bounds.Top, diameter, diameter, 270, 90);
        path.AddArc(bounds.Right - diameter, bounds.Bottom - diameter, diameter, diameter, 0, 90);
        path.AddArc(bounds.Left, bounds.Bottom - diameter, diameter, diameter, 90, 90);
        path.CloseFigure();
        return path;
    }

    /// <summary>Cell rectangle in client coordinates (header offset + grid rect minus scroll).</summary>
    private Rectangle GetCellBounds(int cellIndex)
    {
        var gridBounds = cardRects[cellIndex];
        return gridBounds with { Y = SearchHeaderHeight + gridBounds.Y - scrollOffset };
    }

    /// <summary>Close button square in the floating title bar, left-aligned.</summary>
    private Rectangle GetCloseButtonBounds(Rectangle bodyBounds)
    {
        var buttonSize = BrowserTheme.Metrics.Scale(20, Dpi);
        var titleHeight = BrowserTabOverviewPolicy.TitleBarHeight(Dpi);
        var gap = BrowserTabOverviewPolicy.TitleBarGap(Dpi);
        var barTop = bodyBounds.Top - titleHeight - gap;
        return new Rectangle(
            bodyBounds.Left,
            barTop + ((titleHeight - buttonSize) / 2),
            buttonSize,
            buttonSize);
    }

    private int GetCellIndexAt(Point location)
    {
        for (var cellIndex = 0; cellIndex < cardRects.Count; cellIndex++)
        {
            if (GetCellBounds(cellIndex).Contains(location))
            {
                return cellIndex;
            }
        }

        return -1;
    }

    protected override void OnMouseClick(MouseEventArgs args)
    {
        base.OnMouseClick(args);

        if (searchCapsuleBounds.Contains(args.Location))
        {
            searchBox.Focus();
            return;
        }

        if (args.Location.Y < SearchHeaderHeight)
        {
            return;
        }

        if (args.Button == MouseButtons.Left)
        {
            for (var cellIndex = 0; cellIndex < cards.Count; cellIndex++)
            {
                if (GetCloseButtonBounds(GetCellBounds(cellIndex)).Contains(args.Location))
                {
                    TabCloseRequested?.Invoke(this, new BrowserTabRequestedEventArgs(cards[cellIndex].Id));
                    return;
                }
            }
        }

        var hitIndex = GetCellIndexAt(args.Location);
        if (hitIndex < 0)
        {
            return;
        }

        if (ShowNewTabCard && hitIndex == cards.Count)
        {
            if (args.Button == MouseButtons.Left)
            {
                NewTabRequested?.Invoke(this, EventArgs.Empty);
            }

            return;
        }

        var tabId = cards[hitIndex].Id;
        if (args.Button == MouseButtons.Middle)
        {
            TabCloseRequested?.Invoke(this, new BrowserTabRequestedEventArgs(tabId));
        }
        else if (args.Button == MouseButtons.Left)
        {
            TabSelected?.Invoke(this, new BrowserTabRequestedEventArgs(tabId));
        }
    }

    protected override void OnMouseWheel(MouseEventArgs args)
    {
        base.OnMouseWheel(args);
        var scrollStep = BrowserTheme.Metrics.Scale(48, Dpi);
        var nextOffset = Math.Clamp(
            scrollOffset - (Math.Sign(args.Delta) * scrollStep),
            0,
            MaxScrollOffset);
        if (nextOffset != scrollOffset)
        {
            scrollOffset = nextOffset;
            Invalidate();
        }
    }

    protected override void OnResize(EventArgs args)
    {
        base.OnResize(args);
        RecomputeLayout();
    }

    private void RecomputeLayout()
    {
        PositionSearchBox();
        cardRects = BrowserTabOverviewPolicy.CardRects(ClientSize.Width, ClientSize.Height, CellCount, Dpi);
        scrollOffset = Math.Clamp(scrollOffset, 0, MaxScrollOffset);
    }
}

/// <summary>
/// Per-tab display state handed to the overview grid. The snapshot image
/// stays owned (and disposed) by the source BrowserTab.
/// </summary>
internal sealed record BrowserTabOverviewCard(Guid Id, string Title, Image? Snapshot, bool IsActive);
