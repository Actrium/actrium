using System.Drawing;
using System.Drawing.Drawing2D;
using System.Windows.Forms;

namespace Actrium.Windows;

internal sealed class BrowserTabStrip : Panel
{
    private const int GroupTintAlpha = 51;             // 20% opacity (macOS groupTintOpacity = 0.2)
    private const int GroupDropTargetBorderAlpha = 128; // 50% opacity (macOS groupDropTargetBorderOpacity = 0.5)

    private readonly ContextMenuStrip tabMenu = new();
    private readonly System.Windows.Forms.Timer edgeScroll = new() { Interval = 60 };
    private readonly System.Windows.Forms.Timer animTimer = new() { Interval = 16 };

    private IReadOnlyList<BrowserTabHeader> tabs = [];
    private IReadOnlyList<BrowserTabGroupHeader> groups = [];
    private Dictionary<Guid, BrowserTabGroupHeader> groupMap = [];

    private Rectangle[] slots = [];
    private bool[] slotVisible = [];
    private readonly Dictionary<Guid, float> visualTabX = [];
    private readonly Dictionary<Guid, Rectangle> groupHeaderRects = [];
    private readonly Dictionary<Guid, Rectangle> groupAreaRects = [];

    private BrowserTheme theme = BrowserTheme.Light;
    private Guid? activeTabId;
    private Guid? pressedTabId;
    private Guid? pressedGroupId;
    private Guid? menuTabId;
    private Point pressPoint;
    private int dragGrabOffsetX;
    private float dragOriginX;
    private bool dragging;
    private bool isAddressFocused;
    private int dropIndex;
    private Guid? hoveredGroupId;
    private int offset;
    private long orbitStopAt;
    private bool pressedActiveIcon;
    private bool hoveredActiveIcon;
    private (string Text, Font BaseFont, int Dpi, int Width)? measuredLabel;
    private const TextFormatFlags BadgeTextFlags = TextFormatFlags.Left | TextFormatFlags.VerticalCenter
        | TextFormatFlags.SingleLine | TextFormatFlags.NoPadding;

    public event EventHandler<BrowserTabRequestedEventArgs>? TabSelected;
    public event EventHandler<BrowserTabRequestedEventArgs>? TabCloseRequested;
    public event EventHandler<BrowserTabRequestedEventArgs>? OtherTabsCloseRequested;
    public event EventHandler<BrowserTabMoveEventArgs>? TabMoveRequested;
    public event EventHandler<BrowserTabRequestedEventArgs>? GroupCreateFromTabRequested;
    public event EventHandler<BrowserTabGroupAssignEventArgs>? TabAddToGroupRequested;
    public event EventHandler<BrowserTabRequestedEventArgs>? TabRemoveFromGroupRequested;
    public event EventHandler<BrowserTabGroupRequestedEventArgs>? GroupToggleCollapseRequested;
    public event EventHandler<BrowserTabGroupUpdateEventArgs>? GroupUpdateRequested;
    public event EventHandler<BrowserTabGroupRequestedEventArgs>? GroupNewTabRequested;
    public event EventHandler<BrowserTabGroupRequestedEventArgs>? GroupUngroupRequested;
    public event EventHandler<BrowserTabGroupRequestedEventArgs>? GroupCloseRequested;
    public event EventHandler? ActiveBoundsChanged;

    public BrowserTabStrip()
    {
        AccessibleRole = AccessibleRole.PageTabList;
        AccessibleName = BrowserStrings.Get("tab.list");
        SetStyle(ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer
            | ControlStyles.AllPaintingInWmPaint | ControlStyles.ResizeRedraw, true);
        edgeScroll.Tick += (_, _) => ScrollDuringDrag();
        animTimer.Tick += (_, _) => StepAnimation();
    }

    public Rectangle ActiveBounds
    {
        get
        {
            var index = FindTab(activeTabId);
            if (index < 0 || index >= slots.Length || !slotVisible[index])
                return Rectangle.Empty;
            if (dragging && pressedTabId == activeTabId)
            {
                var baseRect = slots[index];
                return new Rectangle((int)Math.Round(dragOriginX), baseRect.Top, baseRect.Width, baseRect.Height);
            }
            return VisibleSlot(index);
        }
    }

    public void ApplyTheme(BrowserTheme palette)
    {
        theme = palette;
        BackColor = palette.BarBackground;
        Font = BrowserThemeManager.Instance.GetUiFont(DeviceDpi);
        ArrangeTabs(reveal: true);
    }

    public void UpdateTabs(
        IReadOnlyList<BrowserTabHeader> nextTabs,
        IReadOnlyList<BrowserTabGroupHeader> nextGroups,
        Guid? selected)
    {
        var reveal = activeTabId != selected;
        if (reveal)
        {
            hoveredActiveIcon = false;
            pressedActiveIcon = false;
            orbitStopAt = 0;
        }
        else if (selected is Guid id && tabs.Any(t => t.Id == id && t.IsLoading)
            && nextTabs.Any(t => t.Id == id && !t.IsLoading))
        {
            orbitStopAt = Environment.TickCount64 + 300;
        }
        tabs = nextTabs;
        groups = nextGroups;
        groupMap = nextGroups.ToDictionary(g => g.Id);
        activeTabId = selected;
        ArrangeTabs(reveal);
    }

    public void UpdateTabs(IReadOnlyList<BrowserTabHeader> nextTabs, Guid? selected)
        => UpdateTabs(nextTabs, groups, selected);

    public void UpdateSecurityState(Guid tabId, BrowserTabSecurityState state)
    {
        var index = FindTab(tabId);
        if (index < 0 || tabs[index].SecurityState == state) return;
        var updated = tabs.ToArray();
        updated[index] = updated[index] with { SecurityState = state };
        tabs = updated;
        if (activeTabId != tabId) return;
        ActiveBoundsChanged?.Invoke(this, EventArgs.Empty);
        Invalidate(ActiveBounds);
    }

    public void RevealActiveTab() => ArrangeTabs(reveal: true);

    public void EnsureActiveTabVisible()
    {
        var active = FindTab(activeTabId);
        if (active < 0 || active >= slots.Length || !slotVisible[active])
            return;
        var slot = slots[active];
        if (slot.Left < offset || slot.Right > offset + Width)
            SetOffset(BrowserToolbarLayoutPolicy.CenterOffset(ContentWidth, Width, slot));
    }

    public void SetAddressFocused(bool focused)
    {
        if (isAddressFocused == focused)
            return;
        isAddressFocused = focused;
        Invalidate();
    }

    private void ArrangeTabs(bool reveal)
    {
        var preferred = tabs.Select(tab => TextRenderer.MeasureText(tab.Title, Font).Width + Scale(48)).ToArray();
        var widths = BrowserToolbarLayoutPolicy.TabWidths(preferred, FindTab(activeTabId), Width, DeviceDpi);
        var gap = BrowserToolbarLayoutPolicy.TabGap(DeviceDpi);
        var height = Scale(BrowserTheme.Metrics.TabRowHeight);
        var top = (Height - height) / 2;

        slots = new Rectangle[tabs.Count];
        slotVisible = new bool[tabs.Count];
        groupHeaderRects.Clear();
        groupAreaRects.Clear();

        var left = 0;
        Guid? openGroupId = null;
        var openGroupStart = 0;

        void CloseGroupArea(int rightEdge)
        {
            if (openGroupId is { } gid)
            {
                groupAreaRects[gid] = new Rectangle(openGroupStart, top, Math.Max(0, rightEdge - openGroupStart), height);
                openGroupId = null;
            }
        }

        for (var index = 0; index < tabs.Count; index++)
        {
            var tab = tabs[index];
            var gid = tab.GroupId is { } g && groupMap.ContainsKey(g) ? g : (Guid?)null;

            if (gid != openGroupId)
            {
                if (openGroupId is not null)
                {
                    CloseGroupArea(Math.Max(openGroupStart, left - gap));
                    left += Scale(4);
                }

                if (gid is { } newGid)
                {
                    openGroupId = newGid;
                    openGroupStart = left;
                    var group = groupMap[newGid];
                    var headerWidth = MeasureGroupHeaderWidth(group);
                    groupHeaderRects[newGid] = new Rectangle(left, top, headerWidth, height);
                    left += headerWidth + gap;
                }
            }

            if (gid is { } activeGid && groupMap[activeGid].IsCollapsed && tab.Id != activeTabId)
            {
                slotVisible[index] = false;
                slots[index] = new Rectangle(groupHeaderRects[activeGid].Left, top, 0, height);
                continue;
            }

            slotVisible[index] = true;
            slots[index] = new Rectangle(left, top, widths[index], height);
            left += widths[index] + gap;
        }

        if (openGroupId is not null)
        {
            CloseGroupArea(Math.Max(openGroupStart, left - gap));
        }

        // Sync visual animation positions for newly added tabs.
        var currentIds = new HashSet<Guid>(tabs.Select(t => t.Id));
        foreach (var stale in visualTabX.Keys.Where(id => !currentIds.Contains(id)).ToList())
            visualTabX.Remove(stale);
        for (var index = 0; index < tabs.Count; index++)
        {
            if (!visualTabX.ContainsKey(tabs[index].Id))
                visualTabX[tabs[index].Id] = slots[index].Left;
        }

        if (reveal && FindTab(activeTabId) is var active && active >= 0 && slotVisible[active])
            offset = BrowserToolbarLayoutPolicy.CenterOffset(ContentWidth, Width, slots[active]);
        SetOffset(offset);
        StartAnimationIfNeeded();
    }

    private int MeasureGroupHeaderWidth(BrowserTabGroupHeader group)
    {
        var showCount = group.IsCollapsed;
        var countWidth = showCount ? TextRenderer.MeasureText(tabs.Count(t => t.GroupId == group.Id).ToString(), Font).Width : 0;
        if (string.IsNullOrEmpty(group.Name))
        {
            return showCount ? Scale(24) + countWidth + Scale(8) : Scale(26);
        }
        var displayName = group.Name.Length > 10 ? group.Name[..10] + "…" : group.Name;
        using var boldFont = new Font(Font, FontStyle.Bold);
        var nameWidth = TextRenderer.MeasureText(displayName, boldFont).Width;
        var extra = showCount ? countWidth + Scale(10) : Scale(8);
        return Math.Clamp(Scale(24) + nameWidth + extra, Scale(56), Scale(176));
    }

    private int ContentWidth
    {
        get
        {
            var maxRight = 0;
            for (var i = 0; i < slots.Length; i++)
            {
                if (slotVisible[i] && slots[i].Right > maxRight)
                    maxRight = slots[i].Right;
            }
            foreach (var rect in groupAreaRects.Values)
            {
                if (rect.Right > maxRight)
                    maxRight = rect.Right;
            }
            return maxRight;
        }
    }

    private int Scale(int value) => BrowserTheme.Metrics.Scale(value, DeviceDpi);

    private int FindTab(Guid? id)
    {
        for (var index = 0; index < tabs.Count; index++)
        {
            if (tabs[index].Id == id)
                return index;
        }
        return -1;
    }

    private Rectangle VisibleSlot(int index)
    {
        var bounds = slots[index];
        if (visualTabX.TryGetValue(tabs[index].Id, out var vx))
            bounds = new Rectangle((int)Math.Round(vx), bounds.Top, bounds.Width, bounds.Height);
        bounds.Offset(-offset, 0);
        return bounds;
    }

    private Rectangle TargetSlot(int index)
    {
        var bounds = slots[index];
        if (!dragging)
            return bounds;

        var source = FindTab(pressedTabId);
        if (source < 0 || index == source || !slotVisible[index])
            return bounds;

        // Pre-drop slot shifting: open a gap at dropIndex while dragging.
        var shift = slots[source].Width + BrowserToolbarLayoutPolicy.TabGap(DeviceDpi);
        if (source < dropIndex && index > source && index <= dropIndex)
            bounds.Offset(-shift, 0);
        else if (source > dropIndex && index >= dropIndex && index < source)
            bounds.Offset(shift, 0);
        return bounds;
    }

    private void StartAnimationIfNeeded()
    {
        if (!animTimer.Enabled)
            animTimer.Start();
    }

    private void StepAnimation()
    {
        var anyMoving = false;
        for (var index = 0; index < tabs.Count; index++)
        {
            if (!slotVisible[index])
                continue;
            var id = tabs[index].Id;
            if (dragging && pressedTabId == id)
                continue;
            var targetX = (float)TargetSlot(index).Left;
            if (!visualTabX.TryGetValue(id, out var currentX))
                currentX = targetX;
            var diff = targetX - currentX;
            if (Math.Abs(diff) < 0.75f)
            {
                visualTabX[id] = targetX;
            }
            else
            {
                visualTabX[id] = currentX + diff * 0.28f;
                anyMoving = true;
            }
        }

        if (!anyMoving && !dragging && !IsOrbitActive)
            animTimer.Stop();
        ActiveBoundsChanged?.Invoke(this, EventArgs.Empty);
        Invalidate();
    }

    private Guid? HitTestGroupHeader(Point point)
    {
        foreach (var (gid, rect) in groupHeaderRects)
        {
            var visible = rect;
            visible.Offset(-offset, 0);
            if (visible.Contains(point))
                return gid;
        }
        return null;
    }

    private int HitTest(Point point)
    {
        for (var index = 0; index < slots.Length; index++)
        {
            if (slotVisible[index] && VisibleSlot(index).Contains(point))
                return index;
        }
        return -1;
    }

    private void SetOffset(int value)
    {
        offset = Math.Clamp(value, 0, Math.Max(0, ContentWidth - Width));
        ActiveBoundsChanged?.Invoke(this, EventArgs.Empty);
        Invalidate();
    }

    protected override void OnSizeChanged(EventArgs args)
    {
        base.OnSizeChanged(args);
        ArrangeTabs(reveal: true);
    }

    protected override void OnPaint(PaintEventArgs args)
    {
        base.OnPaint(args);
        args.Graphics.SmoothingMode = SmoothingMode.AntiAlias;

        // 1. Paint tab group background washes & borders (macOS 20% fill, 2dp border; 50% border on drop hover).
        foreach (var group in groups)
        {
            if (!groupAreaRects.TryGetValue(group.Id, out var area))
                continue;
            var visibleArea = area;
            visibleArea.Offset(-offset, 0);
            if (visibleArea.Width <= 0 || !visibleArea.IntersectsWith(args.ClipRectangle))
                continue;

            var isDropTarget = dragging && hoveredGroupId == group.Id;
            using var washBrush = new SolidBrush(BrowserTabGroupColors.ToTint(group.Color, GroupTintAlpha));
            using var areaPath = RoundedTab(Rectangle.Inflate(visibleArea, -1, -1));
            args.Graphics.FillPath(washBrush, areaPath);

            var borderAlpha = isDropTarget ? GroupDropTargetBorderAlpha : GroupTintAlpha;
            var borderWidth = Math.Max(1.5f, Scale(2));
            using var borderPen = new Pen(BrowserTabGroupColors.ToTint(group.Color, borderAlpha), borderWidth);
            args.Graphics.DrawPath(borderPen, areaPath);

            if (groupHeaderRects.TryGetValue(group.Id, out var headerRect))
            {
                var visibleHeader = headerRect;
                visibleHeader.Offset(-offset, 0);
                DrawGroupHeader(args.Graphics, visibleHeader, group);
            }
        }

        // 2. Paint all non-dragged visible tabs.
        var hover = dragging ? -1 : HitTest(PointToClient(MousePosition));
        var draggedIndex = dragging ? FindTab(pressedTabId) : -1;

        for (var index = 0; index < slots.Length; index++)
        {
            if (!slotVisible[index] || index == draggedIndex)
                continue;
            var bounds = VisibleSlot(index);
            if (!bounds.IntersectsWith(args.ClipRectangle))
                continue;

            var tab = tabs[index];
            DrawTab(args.Graphics, bounds, tab, hover == index, isFloating: false);
        }

        // 3. Paint the dragged tab floating on top following the mouse cursor.
        if (draggedIndex >= 0 && draggedIndex < slots.Length && slotVisible[draggedIndex])
        {
            var baseRect = slots[draggedIndex];
            var floatingBounds = new Rectangle((int)Math.Round(dragOriginX), baseRect.Top, baseRect.Width, baseRect.Height);
            DrawTab(args.Graphics, floatingBounds, tabs[draggedIndex], hovered: true, isFloating: true);
        }
    }

    private void DrawGroupHeader(Graphics graphics, Rectangle bounds, BrowserTabGroupHeader group)
    {
        var showCount = group.IsCollapsed;
        var count = showCount ? tabs.Count(t => t.GroupId == group.Id) : 0;
        var chevron = group.IsCollapsed ? "▸" : "▾";
        var x = bounds.Left + Scale(6);

        var chevronRect = new Rectangle(x, bounds.Top, Scale(14), bounds.Height);
        TextRenderer.DrawText(graphics, chevron, Font, chevronRect, theme.BarForeground,
            TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.SingleLine);
        x += Scale(15);

        if (!string.IsNullOrEmpty(group.Name))
        {
            var displayName = group.Name.Length > 10 ? group.Name[..10] + "…" : group.Name;
            using var boldFont = new Font(Font, FontStyle.Bold);
            var trailingWidth = showCount ? TextRenderer.MeasureText(count.ToString(), Font).Width + Scale(6) : Scale(4);
            var nameRect = new Rectangle(x, bounds.Top, Math.Max(0, bounds.Right - trailingWidth - x), bounds.Height);
            TextRenderer.DrawText(graphics, displayName, boldFont, nameRect, theme.BarForeground,
                TextFormatFlags.EndEllipsis | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix | TextFormatFlags.SingleLine);
            x = nameRect.Right + Scale(2);
        }

        if (showCount)
        {
            var countRect = new Rectangle(x, bounds.Top, Math.Max(0, bounds.Right - Scale(4) - x), bounds.Height);
            TextRenderer.DrawText(graphics, count.ToString(), Font, countRect, theme.BarForegroundMuted,
                TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.SingleLine);
        }
    }

    private void DrawTab(Graphics graphics, Rectangle bounds, BrowserTabHeader tab, bool hovered, bool isFloating)
    {
        var active = activeTabId == tab.Id;
        var fillColor = isFloating
            ? theme.TabActiveBackground
            : active ? theme.TabActiveBackground : hovered ? theme.ControlHover : theme.SidebarBackground;
        var plateRect = Rectangle.Inflate(bounds, -1, -1);
        var showInputBlueBorder = active && isAddressFocused && !isFloating;

        using var plate = new SolidBrush(fillColor);
        using var path = RoundedTab(plateRect);
        graphics.FillPath(plate, path);
        if (showInputBlueBorder)
        {
            using var outline = new Pen(theme.Accent, Math.Max(2f, Scale(2)));
            graphics.DrawPath(outline, path);
        }

        var iconBox = IconBox(bounds, active);
        var identityBounds = DrawIdentity(graphics, tab, iconBox, active);
        if (active)
            return;

        var title = tab.IsLoading ? BrowserStrings.Format("tab.loadingTitleFormat", tab.Title) : tab.Title;
        var titleBounds = Rectangle.FromLTRB(identityBounds.Right + Scale(4), bounds.Top, bounds.Right - Scale(8), bounds.Bottom);
        TextRenderer.DrawText(graphics, title, Font, titleBounds, theme.BarForeground,
            TextFormatFlags.EndEllipsis | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix | TextFormatFlags.SingleLine);
    }

    private GraphicsPath RoundedTab(Rectangle bounds)
    {
        var diameter = Math.Min(Scale(14), Math.Min(bounds.Width, bounds.Height));
        var path = new GraphicsPath();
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

    private static string? SecuritySymbol(BrowserTabSecurityState state) => state switch
    {
        BrowserTabSecurityState.Trusted => "✓",
        BrowserTabSecurityState.Fair => "*",
        BrowserTabSecurityState.Warning or BrowserTabSecurityState.Danger => "!",
        BrowserTabSecurityState.Unavailable or BrowserTabSecurityState.Unknown => null,
        _ => throw new ArgumentOutOfRangeException(nameof(state))
    };

    private static string SecurityLabel(BrowserTabSecurityState state) => state switch
    {
        BrowserTabSecurityState.Trusted => "Sealed",
        BrowserTabSecurityState.Fair => "Accepted",
        BrowserTabSecurityState.Warning => "Broken",
        BrowserTabSecurityState.Danger => "Danger",
        BrowserTabSecurityState.Unavailable => "Unavailable",
        BrowserTabSecurityState.Unknown => "Unknown",
        _ => throw new ArgumentOutOfRangeException(nameof(state))
    };

    private static Color BadgeColor(BrowserTabSecurityState state) => state switch
    {
        BrowserTabSecurityState.Trusted => Color.FromArgb(0x09, 0x60, 0x3E),
        BrowserTabSecurityState.Fair => Color.FromArgb(0x93, 0xD6, 0x29),
        BrowserTabSecurityState.Warning or BrowserTabSecurityState.Danger => Color.FromArgb(0xD9, 0x2E, 0x2E),
        _ => TabSecurity.ColorFor(state)
    };

    private static string? BadgeDisplayText(BrowserTabSecurityState state, bool active)
    {
        var symbol = SecuritySymbol(state);
        if (!active) return symbol;
        var label = SecurityLabel(state);
        return symbol is null ? label : $"{symbol} {label}";
    }

    private BrowserTabHeader? ActiveHeader
    {
        get
        {
            var index = FindTab(activeTabId);
            return index >= 0 ? tabs[index] : null;
        }
    }

    private bool IsOrbitActive => ActiveHeader?.IsLoading == true;

    private Rectangle IconBox(Rectangle bounds, bool active)
    {
        var size = Scale(16);
        return new Rectangle(bounds.Left + Scale(active ? 50 : 6), bounds.Top + (bounds.Height - size) / 2, size, size);
    }

    private Font CreateBadgeFont() => new(Font.FontFamily, 6.8f, FontStyle.Bold);

    private int MeasureLabel(string text)
    {
        if (measuredLabel is { } cached && cached.Text == text && cached.BaseFont == Font && cached.Dpi == DeviceDpi)
            return cached.Width;

        using var graphics = CreateGraphics();
        using var font = CreateBadgeFont();
        var width = TextRenderer.MeasureText(graphics, text, font, Size.Empty, BadgeTextFlags).Width;
        measuredLabel = (text, Font, DeviceDpi, width);
        return width;
    }

    private (Rectangle Bounds, Rectangle Capsule) BadgeLayout(Rectangle icon, BrowserTabSecurityState state, bool active)
    {
        var text = BadgeDisplayText(state, active);
        if (text is null) return (icon, Rectangle.Empty);

        var capsuleHeight = Scale(13);
        var hPad = Scale(4);
        var textWidth = MeasureLabel(text);
        var capsuleWidth = active
            ? textWidth + 2 * hPad
            : Math.Max(Scale(17), textWidth + 2 * hPad);
        var capsuleLeft = icon.Right + Scale(4);
        var capsuleTop = icon.Top + (icon.Height - capsuleHeight) / 2;
        var capsule = new Rectangle(capsuleLeft, capsuleTop, capsuleWidth, capsuleHeight);
        var bounds = Rectangle.FromLTRB(icon.Left, icon.Top, capsule.Right, icon.Bottom);
        return (bounds, capsule);
    }

    // Painting, mouse input and the sibling address editor share the same geometry.
    public Rectangle ActiveIconBounds
    {
        get
        {
            var bounds = ActiveBounds;
            if (bounds.IsEmpty || ActiveHeader is not { } tab) return Rectangle.Empty;
            return BadgeLayout(IconBox(bounds, true), tab.SecurityState, active: true).Bounds;
        }
    }

    private void SetIconHover(bool hovered)
    {
        if (hoveredActiveIcon == hovered) return;
        hoveredActiveIcon = hovered;
    }

    private void DrawSecurityBadge(Graphics graphics, Rectangle capsule, BrowserTabSecurityState state, bool active)
    {
        if (capsule.IsEmpty) return;
        var text = BadgeDisplayText(state, active);
        if (text is null) return;

        var color = BadgeColor(state);
        var inverted = state == BrowserTabSecurityState.Trusted;

        using var capsulePath = RoundedCapsule(capsule);
        using var fill = new SolidBrush(inverted ? color : Color.FromArgb(28, color));
        graphics.FillPath(fill, capsulePath);

        var textColor = inverted ? Color.White : color;
        using var badgeFont = CreateBadgeFont();
        const TextFormatFlags centerFlags = TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter
            | TextFormatFlags.NoPrefix | TextFormatFlags.SingleLine | TextFormatFlags.NoPadding;
        TextRenderer.DrawText(graphics, text, badgeFont, capsule, textColor, centerFlags);
    }

    private Rectangle DrawIdentity(Graphics graphics, BrowserTabHeader tab, Rectangle iconBox, bool active)
    {
        var loading = active && tab.IsLoading;
        var faviconSize = Scale(loading ? 10 : 14);
        var faviconBounds = new Rectangle(
            iconBox.Left + (iconBox.Width - faviconSize) / 2,
            iconBox.Top + (iconBox.Height - faviconSize) / 2,
            faviconSize,
            faviconSize);

        var savedState = graphics.Save();
        using (var clipPath = new GraphicsPath())
        {
            clipPath.AddEllipse(faviconBounds);
            graphics.SetClip(clipPath, CombineMode.Intersect);
            if (tab.Favicon is { } favicon)
            {
                graphics.DrawImage(favicon, faviconBounds);
            }
            else
            {
                using var pen = new Pen(theme.BarForegroundMuted);
                graphics.DrawEllipse(pen, faviconBounds);
                graphics.DrawEllipse(pen, Rectangle.Inflate(faviconBounds, -faviconBounds.Width / 3, 0));
                graphics.DrawLine(pen, faviconBounds.Left, faviconBounds.Top + faviconBounds.Height / 2,
                    faviconBounds.Right, faviconBounds.Top + faviconBounds.Height / 2);
            }
        }
        graphics.Restore(savedState);

        if (loading)
            DrawLoadingRing(graphics, iconBox);

        var (bounds, capsule) = BadgeLayout(iconBox, tab.SecurityState, active);
        DrawSecurityBadge(graphics, capsule, tab.SecurityState, active);
        return bounds;
    }

    private void DrawLoadingRing(Graphics graphics, Rectangle box)
    {
        var strokeWidth = Math.Max(1.4f, Scale(1) * 1.4f);
        var ring = RectangleF.Inflate(box, -strokeWidth, -strokeWidth);
        using var trackPen = new Pen(Color.FromArgb(56, theme.BarForegroundMuted), strokeWidth);
        graphics.DrawEllipse(trackPen, ring);

        var angle = (float)((Environment.TickCount64 % 720L) / 720.0 * 360.0);
        using var arcPen = new Pen(theme.Accent, strokeWidth) { StartCap = LineCap.Round, EndCap = LineCap.Round };
        graphics.DrawArc(arcPen, ring, angle, 230f);
    }

    private static GraphicsPath RoundedCapsule(Rectangle bounds)
    {
        var path = new GraphicsPath();
        var diameter = Math.Min(bounds.Width, bounds.Height);
        if (diameter <= 0)
        {
            path.AddRectangle(bounds);
            return path;
        }
        path.AddArc(bounds.Left, bounds.Top, diameter, diameter, 90, 180);
        path.AddArc(bounds.Right - diameter, bounds.Top, diameter, diameter, 270, 180);
        path.CloseFigure();
        return path;
    }

    private void DrawOrbitalRing(Graphics graphics, Rectangle box, Color color, bool frontLayer)
    {
        var cx = box.Left + box.Width / 2f;
        var cy = box.Top + box.Height / 2f;
        var rx = box.Width * 0.48f;
        var ry = box.Height * 0.22f;
        const double tilt = -Math.PI / 4.0; // 45-degree diagonal tilt
        var cosTilt = (float)Math.Cos(tilt);
        var sinTilt = (float)Math.Sin(tilt);

        const double periodMs = 1150.0;
        var phase = ((Environment.TickCount64 % periodMs) / periodMs) * 2.0 * Math.PI;
        const double arcSpan = 1.35 * Math.PI;
        const int steps = 40;

        var strokeColor = frontLayer ? color : Color.FromArgb(140, color);
        var lineWidth = frontLayer ? Math.Max(1.6f, Scale(1) * 1.65f) : Math.Max(1.25f, Scale(1) * 1.3f);
        using var pen = new Pen(strokeColor, lineWidth)
        {
            StartCap = LineCap.Round,
            EndCap = LineCap.Round,
            LineJoin = LineJoin.Round,
        };

        PointF? prev = null;
        for (var i = 0; i <= steps; i++)
        {
            var theta = phase + (i / (double)steps) * arcSpan;
            var sinTheta = Math.Sin(theta);
            var isFront = sinTheta >= 0;
            if (isFront == frontLayer)
            {
                var lx = rx * (float)Math.Cos(theta);
                var ly = ry * (float)sinTheta;
                var pt = new PointF(
                    cx + lx * cosTilt - ly * sinTilt,
                    cy + lx * sinTilt + ly * cosTilt);
                if (prev is { } p)
                    graphics.DrawLine(pen, p, pt);
                prev = pt;
            }
            else
            {
                prev = null;
            }
        }
    }

    protected override void OnMouseDown(MouseEventArgs args)
    {
        base.OnMouseDown(args);

        if (HitTestGroupHeader(args.Location) is { } gid)
        {
            if (args.Button == MouseButtons.Right)
            {
                OpenGroupEditor(gid);
                return;
            }
            if (args.Button == MouseButtons.Left)
            {
                pressedGroupId = gid;
                pressPoint = args.Location;
                return;
            }
        }

        var index = HitTest(args.Location);
        if (index < 0)
            return;

        if (args.Button == MouseButtons.Right)
        {
            ShowTabMenu(tabs[index].Id, args.Location);
            return;
        }
        if (args.Button == MouseButtons.Left)
        {
            pressedTabId = tabs[index].Id;
            pressedActiveIcon = pressedTabId == activeTabId && ActiveIconBounds.Contains(args.Location);
            pressPoint = args.Location;
            var visible = VisibleSlot(index);
            dragGrabOffsetX = args.X - visible.Left;
            dragOriginX = visible.Left;
            Capture = true;
        }
    }

    protected override void OnMouseMove(MouseEventArgs args)
    {
        base.OnMouseMove(args);
        if (pressedTabId is not null && !dragging)
        {
            var threshold = SystemInformation.DragSize;
            dragging = Math.Abs(args.X - pressPoint.X) >= threshold.Width / 2
                || Math.Abs(args.Y - pressPoint.Y) >= threshold.Height / 2;
            if (dragging)
            {
                edgeScroll.Enabled = true;
                StartAnimationIfNeeded();
            }
        }

        if (dragging && FindTab(pressedTabId) is var source && source >= 0)
        {
            var tabWidth = slots[source].Width;
            dragOriginX = Math.Clamp(args.X - dragGrabOffsetX, 0, Math.Max(0, Width - tabWidth));
            UpdateDragTarget(args.X);
            ActiveBoundsChanged?.Invoke(this, EventArgs.Empty);
        }

        SetIconHover(!dragging && ActiveIconBounds.Contains(args.Location));
        Invalidate();
    }

    protected override void OnMouseLeave(EventArgs args)
    {
        base.OnMouseLeave(args);
        SetIconHover(false);
        Invalidate();
    }

    protected override void OnMouseUp(MouseEventArgs args)
    {
        base.OnMouseUp(args);

        if (pressedGroupId is { } gid)
        {
            pressedGroupId = null;
            if (args.Button == MouseButtons.Left && HitTestGroupHeader(args.Location) == gid
                && groupHeaderRects.TryGetValue(gid, out var headerRect))
            {
                var visibleHeader = headerRect;
                visibleHeader.Offset(-offset, 0);
                // Clicking the chevron (left 22dp) toggles collapse; clicking the label/count opens the editor.
                if (args.X <= visibleHeader.Left + Scale(22))
                    GroupToggleCollapseRequested?.Invoke(this, new BrowserTabGroupRequestedEventArgs(gid));
                else
                    OpenGroupEditor(gid);
            }
            return;
        }

        var index = HitTest(args.Location);
        if (args.Button == MouseButtons.Middle && index >= 0)
            TabCloseRequested?.Invoke(this, new BrowserTabRequestedEventArgs(tabs[index].Id));
        if (args.Button != MouseButtons.Left || pressedTabId is not Guid id)
            return;

        var identityClick = pressedActiveIcon && activeTabId == id && ActiveIconBounds.Contains(args.Location);
        var wasDragging = dragging;
        var targetIndex = dropIndex;
        var targetGroup = hoveredGroupId;
        var inside = ClientRectangle.Contains(args.Location);
        ResetDrag();

        if (wasDragging && inside)
        {
            TabMoveRequested?.Invoke(this, new BrowserTabMoveEventArgs(id, targetIndex, targetGroup));
        }
        else if (!wasDragging && index >= 0 && tabs[index].Id == id)
        {
            if (identityClick && tabs[index].SecurityState == BrowserTabSecurityState.Unavailable)
                return;
            TabSelected?.Invoke(this, new BrowserTabRequestedEventArgs(id, identityClick));
        }
    }

    protected override void OnMouseCaptureChanged(EventArgs args)
    {
        base.OnMouseCaptureChanged(args);
        if (!Capture && pressedTabId is not null)
            ResetDrag();
    }

    private void ResetDrag()
    {
        pressedTabId = null;
        pressedActiveIcon = false;
        dragging = false;
        hoveredGroupId = null;
        edgeScroll.Stop();
        Capture = false;
        StartAnimationIfNeeded();
        Invalidate();
    }

    private void ScrollDuringDrag()
    {
        var pointer = PointToClient(MousePosition);
        if (pointer.Y < 0 || pointer.Y >= Height)
            return;
        var edge = Scale(20);
        var delta = pointer.X < edge ? -edge : pointer.X >= Width - edge ? edge : 0;
        if (delta != 0)
        {
            SetOffset(offset + delta);
            UpdateDragTarget(pointer.X);
        }
    }

    private void UpdateDragTarget(int pointerX)
    {
        if (!dragging || FindTab(pressedTabId) is var source && source < 0)
            return;

        var contentX = pointerX + offset;

        // 1. Compute insertion index for pre-drop slot shifting.
        dropIndex = BrowserToolbarLayoutPolicy.DropIndex(slots, source, contentX);

        // 2. Determine hovered expanded group (strip-edge ungroup threshold = 8dp, matching macOS).
        var edgeThreshold = Scale(8);
        if (pointerX <= edgeThreshold || pointerX >= Width - edgeThreshold)
        {
            hoveredGroupId = null;
        }
        else
        {
            Guid? foundGroup = null;
            foreach (var (gid, area) in groupAreaRects)
            {
                if (groupMap.TryGetValue(gid, out var grp) && !grp.IsCollapsed
                    && contentX >= area.Left && contentX <= area.Right)
                {
                    foundGroup = gid;
                    break;
                }
            }
            hoveredGroupId = foundGroup;
        }
    }

    private void OpenGroupEditor(Guid groupId)
    {
        if (!groupMap.TryGetValue(groupId, out var group)
            || !groupHeaderRects.TryGetValue(groupId, out var rect))
            return;
        var visible = rect;
        visible.Offset(-offset, 0);
        BrowserTabGroupEditor.Show(
            this,
            new Point(visible.Left, visible.Bottom + Scale(4)),
            group,
            theme,
            (name, color) => GroupUpdateRequested?.Invoke(this, new BrowserTabGroupUpdateEventArgs(groupId, name, color)),
            () => GroupNewTabRequested?.Invoke(this, new BrowserTabGroupRequestedEventArgs(groupId)),
            () => GroupUngroupRequested?.Invoke(this, new BrowserTabGroupRequestedEventArgs(groupId)),
            () => GroupCloseRequested?.Invoke(this, new BrowserTabGroupRequestedEventArgs(groupId)));
    }

    protected override void OnMouseWheel(MouseEventArgs args)
    {
        base.OnMouseWheel(args);
        if (args is HandledMouseEventArgs handled)
            handled.Handled = true;
        ScrollByWheel(args.Delta);
    }

    public void ScrollByWheel(int delta)
    {
        var amount = (int)(delta / (double)SystemInformation.MouseWheelScrollDelta * Scale(96));
        SetOffset(offset - amount);
    }

    protected override void WndProc(ref Message message)
    {
        const int horizontalWheel = 0x020E;
        if (message.Msg == horizontalWheel)
        {
            ScrollByWheel(-unchecked((short)(message.WParam.ToInt64() >> 16)));
            return;
        }
        base.WndProc(ref message);
    }

    private void ShowTabMenu(Guid tabId, Point location)
    {
        menuTabId = tabId;
        var tab = tabs.FirstOrDefault(t => t.Id == tabId);
        tabMenu.Items.Clear();

        tabMenu.Items.Add("Add to New Group", null, (_, _) =>
            GroupCreateFromTabRequested?.Invoke(this, new BrowserTabRequestedEventArgs(tabId)));

        if (groups.Count > 0)
        {
            var moveMenu = new ToolStripMenuItem("Move to Group");
            foreach (var group in groups)
            {
                if (tab?.GroupId == group.Id)
                    continue;
                var label = string.IsNullOrEmpty(group.Name)
                    ? BrowserTabGroupColors.DisplayName(group.Color)
                    : group.Name;
                var gid = group.Id;
                moveMenu.DropDownItems.Add(label, null, (_, _) =>
                    TabAddToGroupRequested?.Invoke(this, new BrowserTabGroupAssignEventArgs(tabId, gid)));
            }
            if (moveMenu.DropDownItems.Count > 0)
                tabMenu.Items.Add(moveMenu);
        }

        if (tab?.GroupId is not null)
        {
            tabMenu.Items.Add("Remove from Group", null, (_, _) =>
                TabRemoveFromGroupRequested?.Invoke(this, new BrowserTabRequestedEventArgs(tabId)));
        }

        tabMenu.Items.Add(new ToolStripSeparator());
        tabMenu.Items.Add(BrowserStrings.Get("menu.closeTab"), null, (_, _) => RequestMenuClose(otherTabs: false));
        var closeOthers = tabMenu.Items.Add(BrowserStrings.Get("menu.closeOtherTabs"), null, (_, _) => RequestMenuClose(otherTabs: true));
        closeOthers.Enabled = tabs.Count > 1;

        tabMenu.Show(this, location);
    }

    private void RequestMenuClose(bool otherTabs)
    {
        if (menuTabId is not Guid id)
            return;
        var handler = otherTabs ? OtherTabsCloseRequested : TabCloseRequested;
        handler?.Invoke(this, new BrowserTabRequestedEventArgs(id));
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
        {
            edgeScroll.Dispose();
            animTimer.Dispose();
            tabMenu.Dispose();
        }
        base.Dispose(disposing);
    }
}

internal sealed class BrowserTabMoveEventArgs(Guid tabId, int index, Guid? targetGroupId = null) : EventArgs
{
    public Guid TabId { get; } = tabId;
    public int Index { get; } = index;
    public Guid? TargetGroupId { get; } = targetGroupId;
}

internal sealed class BrowserTabGroupAssignEventArgs(Guid tabId, Guid groupId) : EventArgs
{
    public Guid TabId { get; } = tabId;
    public Guid GroupId { get; } = groupId;
}

internal sealed class BrowserTabGroupRequestedEventArgs(Guid groupId) : EventArgs
{
    public Guid GroupId { get; } = groupId;
}

internal sealed class BrowserTabGroupUpdateEventArgs(Guid groupId, string? name, BrowserTabGroupColor? color) : EventArgs
{
    public Guid GroupId { get; } = groupId;
    public string? Name { get; } = name;
    public BrowserTabGroupColor? Color { get; } = color;
}

// The favicon stays owned by the source BrowserTab.
internal sealed record BrowserTabHeader(
    Guid Id,
    string Title,
    bool IsLoading,
    Image? Favicon,
    Guid? GroupId = null,
    BrowserTabSecurityState SecurityState = BrowserTabSecurityState.Unknown);

internal sealed class BrowserTabRequestedEventArgs(Guid tabId, bool identityClick = false) : EventArgs
{
    public bool IdentityClick { get; } = identityClick;
    public Guid TabId { get; } = tabId;
}
