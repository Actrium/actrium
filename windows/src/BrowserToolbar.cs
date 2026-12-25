using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Text;
using System.Windows.Forms;

namespace Actrium.Windows;

/// <summary>
/// Compact browser header. Navigation and the address field occupy the
/// selected tab, with window-level actions at the right of the strip.
/// </summary>
// A UserControl forwards background clicks to a child, including the address box.
internal sealed class BrowserToolbar : Panel
{
    private readonly BrowserThemedButton newTabButton;
    private readonly BrowserThemedButton overviewButton;
    private readonly BrowserThemedButton backButton;
    private readonly BrowserThemedButton forwardButton;
    private readonly BrowserThemedButton reloadButton;
    private readonly BrowserThemedButton bookmarkButton;
    private readonly BrowserThemedButton closeTabButton;
    private readonly BrowserThemedButton menuButton;
    private readonly BrowserThemedBorderPanel addressPanel;
    private readonly TextBox addressBox;
    private readonly BrowserAddressEditState addressEdit = new();
    private BrowserAddressFocus? overviewAddressFocus;
    private bool writingAddress;
    private readonly ToolTip toolTip;
    private BrowserTheme theme = BrowserTheme.Light;
    private Rectangle actionCapsuleBounds;
    private bool isBookmarked;
    private bool isOverviewActive;

    public event EventHandler? NewTabRequested;
    public event EventHandler? OverviewToggleRequested;
    public event EventHandler? CloseActiveTabRequested;
    public event EventHandler? BackRequested;
    public event EventHandler? ForwardRequested;
    public event EventHandler? ReloadRequested;
    public event EventHandler? BookmarkRequested;
    public event EventHandler<BrowserAddressRequestedEventArgs>? AddressRequested;

    public BrowserTabStrip TabStrip { get; } = new();

    public BrowserToolbar()
    {
        Dock = DockStyle.Top;

        toolTip = new ToolTip();
        newTabButton = CreateGlyphButton(BrowserGlyphs.Get(BrowserMenuCommand.NewTab), "toolbar.tooltip.newTab");
        newTabButton.CircularHover = true;
        overviewButton = CreateGlyphButton(BrowserGlyphs.Get(BrowserMenuCommand.ToggleTabOverview), "toolbar.tooltip.tabOverview");
        overviewButton.CircularHover = true;
        backButton = CreateGlyphButton(BrowserGlyphs.Get(BrowserMenuCommand.Back), "toolbar.tooltip.back");
        forwardButton = CreateGlyphButton(BrowserGlyphs.Get(BrowserMenuCommand.Forward), "toolbar.tooltip.forward");
        reloadButton = CreateGlyphButton(BrowserGlyphs.Get(BrowserMenuCommand.Reload), "toolbar.tooltip.reload");
        reloadButton.CircularHover = true;
        bookmarkButton = CreateGlyphButton(BrowserGlyphs.Get(BrowserMenuCommand.BookmarkPage), "toolbar.tooltip.bookmark");
        bookmarkButton.CircularHover = true;
        closeTabButton = CreateGlyphButton(BrowserGlyphs.Stop, "toolbar.tooltip.closeTab");
        closeTabButton.CircularHover = true;
        menuButton = CreateGlyphButton(BrowserGlyphs.AppMenu, "toolbar.tooltip.menu");
        menuButton.Visible = false;

        addressBox = new AddressTextBox(this)
        {
            BorderStyle = BorderStyle.None,
            AccessibleName = BrowserStrings.Get("toolbar.address"),
            PlaceholderText = BrowserStrings.Get("toolbar.addressPlaceholder"),
        };
        addressPanel = new BrowserThemedBorderPanel(addressBox, drawBorder: false);

        Controls.Add(TabStrip);
        Controls.Add(newTabButton);
        Controls.Add(overviewButton);
        TabStrip.Controls.AddRange([backButton, forwardButton, addressPanel, reloadButton, bookmarkButton, closeTabButton]);
        TabStrip.ActiveBoundsChanged += (_, _) => LayoutActiveTab();
        TabStrip.MouseMove += (_, _) => LayoutActiveTab();
        foreach (var control in new Control[] { TabStrip, addressBox, addressPanel, backButton,
            forwardButton, reloadButton, bookmarkButton, closeTabButton })
        {
            control.MouseEnter += (_, _) => LayoutActiveTab();
            control.MouseLeave += (_, _) => LayoutActiveTab();
            if (control != TabStrip)
                control.MouseWheel += (_, args) => TabStrip.ScrollByWheel(args.Delta);
        }

        newTabButton.Click += (_, _) => NewTabRequested?.Invoke(this, EventArgs.Empty);
        overviewButton.Click += (_, _) => OverviewToggleRequested?.Invoke(this, EventArgs.Empty);
        closeTabButton.Click += (_, _) => CloseActiveTabRequested?.Invoke(this, EventArgs.Empty);
        backButton.Click += (_, _) => BackRequested?.Invoke(this, EventArgs.Empty);
        forwardButton.Click += (_, _) => ForwardRequested?.Invoke(this, EventArgs.Empty);
        reloadButton.Click += (_, _) => ReloadRequested?.Invoke(this, EventArgs.Empty);
        bookmarkButton.Click += (_, _) => BookmarkRequested?.Invoke(this, EventArgs.Empty);
        addressBox.KeyDown += OnAddressKeyDown;
        addressBox.GotFocus += (_, _) =>
        {
            TabStrip.SetAddressFocused(true);
            RenderAddress();
        };
        addressBox.TextChanged += (_, _) =>
        {
            if (!writingAddress && AddressFocused)
                addressEdit.Edit(addressBox.Text);
        };
        addressBox.LostFocus += (_, _) =>
        {
            TabStrip.SetAddressFocused(false);
            // Keep unsubmitted per-tab drafts alive across in-window blur;
            // only explicit submit (Enter) or cancel (Escape) clears the draft.
            RenderAddress();
        };
        overviewButton.LostFocus += (_, _) => overviewAddressFocus = null;

        ApplyTheme(BrowserTheme.Light);
        SetNavigationState(canGoBack: false, canGoForward: false, canReload: false);
        SetBookmarkState(canBookmark: false, isBookmarked: false);
        SetOverviewActive(false);
    }

    /// <summary>Applies palette, typography and DPI-scaled metrics in one pass.</summary>
    public void ApplyTheme(BrowserTheme theme)
    {
        this.theme = theme;
        var dpi = DeviceDpi;
        var barHeight = BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.ToolbarHeight, dpi);
        Height = barHeight;
        MinimumSize = new Size(0, barHeight);
        BackColor = theme.BarBackground;

        var glyphFont = GetGlyphFont(dpi);
        foreach (var button in new[]
        {
            newTabButton, overviewButton, backButton, forwardButton,
            reloadButton, bookmarkButton, closeTabButton, menuButton,
        })
        {
            button.Font = glyphFont;
            button.ApplyTheme(theme);
        }

        foreach (var button in new[] { backButton, forwardButton, reloadButton, bookmarkButton, closeTabButton })
            button.RestingBackground = theme.TabActiveBackground;
        var capsuleBg = theme.IsDark ? theme.CardBackground : Color.White;
        newTabButton.RestingBackground = capsuleBg;
        overviewButton.RestingBackground = capsuleBg;
        UpdateBookmarkButton();
        UpdateOverviewButton();

        addressBox.Font = BrowserThemeManager.Instance.GetUiFont(dpi);
        addressPanel.ApplyTheme(theme);
        TabStrip.ApplyTheme(theme);
        LayoutHeader();
    }

    public bool AddressFocused => addressBox.Focused;
    public bool OverviewButtonFocused => overviewButton.Focused || FindForm()?.ActiveControl == overviewButton;
    public bool IsComposing => addressEdit.IsComposing;

    public void SetAddress(Guid? tabId, string address, string? appTitle = null, string? pendingAddress = null)
    {
        addressEdit.Bind(tabId, address, appTitle, pendingAddress);
        RenderAddress();
    }

    public void CommitAddressEdit()
    {
        addressEdit.EndEdit();
        RenderAddress();
    }

    public bool CancelAddressEdit()
    {
        if (!AddressFocused || !addressEdit.IsEditing || IsComposing)
            return false;
        CommitAddressEdit();
        addressBox.SelectAll();
        return true;
    }

    public BrowserAddressFocus? CaptureAddressFocus() =>
        AddressFocused ? AddressSelection() : overviewAddressFocus;

    private BrowserAddressFocus? AddressSelection() =>
        addressEdit.Capture(addressBox.SelectionStart, addressBox.SelectionLength);

    public bool RestoreAddressFocus(BrowserAddressFocus saved)
    {
        if (!addressEdit.TryRestore(saved))
            return false;
        TabStrip.RevealActiveTab();
        if (!addressBox.Focus())
        {
            CommitAddressEdit();
            return false;
        }
        RenderAddress();
        if (saved.SelectAll)
            addressBox.SelectAll();
        else
            addressBox.Select(saved.Start, saved.Length);
        return true;
    }

    private void RenderAddress()
    {
        var text = addressEdit.GetText(AddressFocused);
        if (IsComposing || addressBox.Text == text)
            return;
        var selectAll = AddressFocused && addressBox.TextLength > 0 &&
            addressBox.SelectionLength == addressBox.TextLength;
        writingAddress = true;
        try
        {
            addressBox.Text = text;
            if (selectAll)
                addressBox.SelectAll();
        }
        finally
        {
            writingAddress = false;
        }
    }

    private sealed class AddressTextBox(BrowserToolbar toolbar) : TextBox
    {
        protected override void WndProc(ref Message message)
        {
            const int WmKillFocus = 0x0008, WmImeStartComposition = 0x010D, WmImeEndComposition = 0x010E;
            if (message.Msg == WmImeStartComposition)
                toolbar.addressEdit.BeginComposition(Text);
            // A mouse press transfers focus to the button before its Click opens the overview.
            if (message.Msg == WmKillFocus && FromHandle(message.WParam) == toolbar.overviewButton)
                toolbar.overviewAddressFocus = toolbar.AddressSelection();

            base.WndProc(ref message);
            if (message.Msg == WmImeEndComposition)
            {
                toolbar.addressEdit.EndComposition(Text);
                toolbar.RenderAddress();
            }
        }
    }

    public void SetNavigationState(bool canGoBack, bool canGoForward, bool canReload)
    {
        backButton.Enabled = canGoBack;
        forwardButton.Enabled = canGoForward;
        reloadButton.Enabled = canReload;
    }

    /// <summary>Star state: outline to add, accent-filled to remove.</summary>
    public void SetBookmarkState(bool canBookmark, bool isBookmarked)
    {
        bookmarkButton.Enabled = canBookmark;
        this.isBookmarked = isBookmarked;
        UpdateBookmarkButton();
    }

    /// <summary>
    /// Overview toggle state: an accent glyph on a pressed surface while
    /// the overview overlay is open, so the toolbar reflects it like a
    /// latched Chrome toolbar action.
    /// </summary>
    public void SetOverviewActive(bool isActive)
    {
        isOverviewActive = isActive;
        UpdateOverviewButton();
    }

    public void FocusAddress()
    {
        TabStrip.RevealActiveTab();
        addressBox.Focus();
        addressBox.SelectAll();
    }

    public void BindAppMenu(ContextMenuStrip menu)
    {
        // WinForms normally dismisses on mouse-down, before the button sees
        // the press. A double-click can reach it with the menu still open.
        var suppressClick = false;
        menu.Closed += (_, args) =>
        {
            suppressClick = args.CloseReason == ToolStripDropDownCloseReason.AppClicked &&
                MouseButtons.HasFlag(MouseButtons.Left) &&
                menuButton.ClientRectangle.Contains(menuButton.PointToClient(MousePosition));
        };
        menuButton.MouseDown += (_, args) =>
        {
            if (!menu.Visible)
                return;

            menu.Close();
            suppressClick = args.Button == MouseButtons.Left;
        };
        // Capture ends after Click, or when the press is abandoned.
        menuButton.MouseCaptureChanged += (_, _) => suppressClick = false;
        menuButton.Click += (_, args) =>
        {
            if (suppressClick && args is MouseEventArgs)
                return;

            if (menu.Visible)
                menu.Close();
            else
                ShowAppMenu(menu);
        };
    }

    /// <summary>
    /// Drops the compact app menu below its ellipsis button, right-aligned
    /// to the button edge like the Chrome/Edge three-dot menu.
    /// </summary>
    public void ShowAppMenu(ContextMenuStrip menu)
    {
        if (menuButton.Visible)
        {
            menu.Show(
                menuButton,
                new Point(menuButton.Width, menuButton.Height),
                ToolStripDropDownDirection.BelowLeft);
        }
        else
        {
            menu.Show(
                this,
                new Point(ClientSize.Width - BrowserToolbarLayoutPolicy.EdgePadding(DeviceDpi), Height),
                ToolStripDropDownDirection.BelowLeft);
        }
    }

    protected override void OnResize(EventArgs args)
    {
        base.OnResize(args);
        LayoutHeader();
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
        {
            toolTip.Dispose();
        }

        base.Dispose(disposing);
    }

    private void LayoutHeader()
    {
        var dpi = DeviceDpi;
        var buttonWidth = BrowserToolbarLayoutPolicy.ButtonWidth(dpi);
        var buttonGap = BrowserToolbarLayoutPolicy.ButtonGap(dpi);
        var edgePadding = BrowserToolbarLayoutPolicy.EdgePadding(dpi);
        var buttonHeight = BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.InputHeight, dpi);
        var top = Math.Max(0, (ClientSize.Height - buttonHeight) / 2);

        var stripWidth = BrowserToolbarLayoutPolicy.TabStripWidth(ClientSize.Width, dpi);
        TabStrip.SetBounds(edgePadding, 0, stripWidth, ClientSize.Height);
        var capsuleStartX = edgePadding + stripWidth + buttonGap;
        var x = capsuleStartX;
        foreach (var button in new[] { newTabButton, overviewButton })
        {
            button.SetBounds(x, top, buttonWidth, buttonHeight);
            x += buttonWidth + buttonGap;
        }
        var capsuleEndX = overviewButton.Right;
        var padX = BrowserTheme.Metrics.Scale(4, dpi);
        var padY = BrowserTheme.Metrics.Scale(2, dpi);
        actionCapsuleBounds = Rectangle.FromLTRB(
            Math.Max(0, capsuleStartX - padX),
            Math.Max(0, top - padY),
            Math.Min(ClientSize.Width - 1, capsuleEndX + padX),
            Math.Min(ClientSize.Height - 1, top + buttonHeight + padY));
        LayoutActiveTab();
        Invalidate();
    }

    protected override void OnPaint(PaintEventArgs e)
    {
        base.OnPaint(e);
        if (actionCapsuleBounds.Width <= 0 || actionCapsuleBounds.Height <= 0)
            return;

        e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
        var d = Math.Min(actionCapsuleBounds.Width, actionCapsuleBounds.Height);
        using var path = new GraphicsPath();
        path.AddArc(actionCapsuleBounds.Left, actionCapsuleBounds.Top, d, d, 180, 90);
        path.AddArc(actionCapsuleBounds.Right - d, actionCapsuleBounds.Top, d, d, 270, 90);
        path.AddArc(actionCapsuleBounds.Right - d, actionCapsuleBounds.Bottom - d, d, d, 0, 90);
        path.AddArc(actionCapsuleBounds.Left, actionCapsuleBounds.Bottom - d, d, d, 90, 90);
        path.CloseFigure();

        var capsuleBg = theme.IsDark ? theme.CardBackground : Color.White;
        using var brush = new SolidBrush(capsuleBg);
        e.Graphics.FillPath(brush, path);
    }

    private void LayoutActiveTab()
    {
        var bounds = TabStrip.ActiveBounds;
        var visible = bounds.IntersectsWith(TabStrip.ClientRectangle);
        var hovered = visible && bounds.Contains(TabStrip.PointToClient(MousePosition));
        var showActions = hovered || reloadButton.Focused || bookmarkButton.Focused || closeTabButton.Focused;
        backButton.Visible = forwardButton.Visible = addressPanel.Visible = visible;
        reloadButton.Visible = bookmarkButton.Visible = closeTabButton.Visible = visible && showActions;
        if (!visible)
            return;

        var dpi = DeviceDpi;
        var buttonWidth = BrowserTheme.Metrics.Scale(22, dpi);
        var inset = BrowserTheme.Metrics.Scale(6, dpi);
        var height = bounds.Height - BrowserTheme.Metrics.Scale(6, dpi);
        var top = bounds.Top + (bounds.Height - height) / 2;
        backButton.SetBounds(bounds.Left + inset, top, buttonWidth, height);
        forwardButton.SetBounds(backButton.Right, top, buttonWidth, height);
        var right = bounds.Right - inset;
        if (showActions)
        {
            closeTabButton.SetBounds(right - buttonWidth, top, buttonWidth, height);
            bookmarkButton.SetBounds(closeTabButton.Left - buttonWidth, top, buttonWidth, height);
            reloadButton.SetBounds(bookmarkButton.Left - buttonWidth, top, buttonWidth, height);
            right = reloadButton.Left;
        }
        var left = TabStrip.ActiveIconBounds.Right + BrowserTheme.Metrics.Scale(2, dpi);
        addressPanel.SetBounds(left, top, Math.Max(0, right - left), height);
    }

    private void UpdateOverviewButton()
    {
        var capsuleBg = theme.IsDark ? theme.CardBackground : Color.White;
        overviewButton.RestingBackground = capsuleBg;
        overviewButton.IsActive = isOverviewActive;
        overviewButton.EnabledForeground = isOverviewActive ? theme.Accent : null;
    }

    private void UpdateBookmarkButton()
    {
        bookmarkButton.Text = (isBookmarked
            ? BrowserGlyphs.BookmarkStarFilled
            : BrowserGlyphs.BookmarkStar).ToString();
        bookmarkButton.EnabledForeground = isBookmarked ? Color.FromArgb(245, 178, 0) : null;
        var label = BrowserStrings.Get(isBookmarked ? "toolbar.tooltip.removeBookmark" : "toolbar.tooltip.bookmark");
        bookmarkButton.AccessibleName = label;
        toolTip.SetToolTip(bookmarkButton, label);
    }

    private BrowserThemedButton CreateGlyphButton(char glyph, string tooltipKey)
    {
        var button = new BrowserThemedButton
        {
            Text = glyph.ToString(),
            AccessibleName = BrowserStrings.Get(tooltipKey),
        };
        toolTip.SetToolTip(button, BrowserStrings.Get(tooltipKey));
        return button;
    }

    private static Font GetGlyphFont(int dpi)
    {
        return BrowserThemeManager.Instance.GetFont(
            GlyphFontFamily.Value,
            BrowserGlyphs.GlyphPointSize,
            dpi);
    }

    /// <summary>
    /// First installed family from the theme's glyph stack. On Win10 19041
    /// Segoe Fluent Icons is absent, so this lands on Segoe MDL2 Assets —
    /// which is why BrowserGlyphs restricts itself to MDL2 codepoints. A
    /// GDI Font constructor would silently substitute a text face for a
    /// missing family (tofu), hence the explicit installed-font probe.
    /// </summary>
    private static readonly Lazy<string> GlyphFontFamily = new(() =>
    {
        using var installedFonts = new InstalledFontCollection();
        var installed = installedFonts.Families
            .Select(family => family.Name)
            .ToHashSet(StringComparer.OrdinalIgnoreCase);
        foreach (var family in BrowserTheme.GlyphFontFamilies)
        {
            if (installed.Contains(family))
            {
                return family;
            }
        }

        // No icon font at all (non-Windows dev host): glyphs degrade to
        // visible placeholder boxes in the UI font instead of crashing.
        return BrowserTheme.UiFontFamily;
    });

    private void OnAddressKeyDown(object? sender, KeyEventArgs args)
    {
        if (args.KeyCode != Keys.Enter || IsComposing)
        {
            return;
        }

        args.Handled = true;
        args.SuppressKeyPress = true;
        SubmitAddress();
    }

    private void SubmitAddress()
    {
        AddressRequested?.Invoke(this, new BrowserAddressRequestedEventArgs(addressBox.Text));
    }
}

internal sealed class BrowserAddressRequestedEventArgs : EventArgs
{
    public BrowserAddressRequestedEventArgs(string address)
    {
        Address = address;
    }

    public string Address { get; }
}

/// <summary>
/// Fully owner-drawn flat button: system-styled buttons cannot follow the
/// shared palette (they always render light), so normal/hover/pressed and
/// disabled states are painted here from the theme instead.
/// </summary>
internal sealed class BrowserThemedButton : Button
{
    private BrowserTheme theme = BrowserTheme.Light;
    private bool isHovered;
    private bool isPressed;
    private Color? restingBackground;
    private Color? enabledForeground;
    private bool circularHover;
    private bool isActive;

    public BrowserThemedButton()
    {
        FlatStyle = FlatStyle.Flat;
        FlatAppearance.BorderSize = 0;
        SetStyle(ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.AllPaintingInWmPaint, true);
    }

    protected override void OnPaintBackground(PaintEventArgs pevent)
    {
        // All background painting is handled in OnPaint to prevent gray/black WinForms artifacts.
    }

    public bool IsActive
    {
        get => isActive;
        set
        {
            isActive = value;
            Invalidate();
        }
    }

    public bool CircularHover
    {
        get => circularHover;
        set
        {
            circularHover = value;
            UpdateCircularRegion();
            Invalidate();
        }
    }

    protected override void OnSizeChanged(EventArgs e)
    {
        base.OnSizeChanged(e);
        UpdateCircularRegion();
    }

    private void UpdateCircularRegion()
    {
        if (!circularHover || ClientSize.Width <= 0 || ClientSize.Height <= 0)
        {
            Region = null;
            return;
        }
        var diameter = Math.Max(1, Math.Min(ClientSize.Width, ClientSize.Height));
        var rect = new Rectangle(
            (ClientSize.Width - diameter) / 2,
            (ClientSize.Height - diameter) / 2,
            diameter,
            diameter);
        using var path = new GraphicsPath();
        path.AddEllipse(rect);
        Region = new Region(path);
    }

    /// <summary>
    /// Resting-surface override for buttons that sit on a non-bar surface,
    /// e.g. the bookmark star inside the address input.
    /// </summary>
    public Color? RestingBackground
    {
        get => restingBackground;
        set
        {
            restingBackground = value;
            Invalidate();
        }
    }

    /// <summary>
    /// Enabled-text override, e.g. the accent-filled bookmark star; null
    /// falls back to the theme bar foreground.
    /// </summary>
    public Color? EnabledForeground
    {
        get => enabledForeground;
        set
        {
            enabledForeground = value;
            Invalidate();
        }
    }

    public void ApplyTheme(BrowserTheme theme)
    {
        this.theme = theme;
        BackColor = theme.BarBackground;
        ForeColor = theme.BarForeground;
        Invalidate();
    }

    protected override void OnMouseEnter(EventArgs args)
    {
        isHovered = true;
        base.OnMouseEnter(args);
        Invalidate();
    }

    protected override void OnMouseLeave(EventArgs args)
    {
        isHovered = false;
        isPressed = false;
        base.OnMouseLeave(args);
        Invalidate();
    }

    protected override void OnMouseDown(MouseEventArgs args)
    {
        if (args.Button == MouseButtons.Left)
        {
            isPressed = true;
        }

        base.OnMouseDown(args);
        Invalidate();
    }

    protected override void OnMouseUp(MouseEventArgs args)
    {
        isPressed = false;
        base.OnMouseUp(args);
        Invalidate();
    }

    private void DrawCircularBackground(Graphics graphics, RectangleF circle)
    {
        if (!Enabled || !(isPressed || isHovered || isActive))
            return;

        graphics.SmoothingMode = SmoothingMode.AntiAlias;
        using var brush = new SolidBrush(isPressed || isActive ? theme.ControlPressed : theme.ControlHover);
        graphics.FillEllipse(brush, circle);
    }

    private void DrawTabAction(Graphics graphics, Color foreground, int circleDiameter)
    {
        graphics.SmoothingMode = SmoothingMode.AntiAlias;
        graphics.PixelOffsetMode = PixelOffsetMode.Half;
        graphics.TranslateTransform(ClientSize.Width / 2f, ClientSize.Height / 2f);
        var diameter = Math.Min(ClientSize.Width, ClientSize.Height);
        var radius = circleDiameter / 2f;
        DrawCircularBackground(graphics, new RectangleF(-radius, -radius, radius * 2, radius * 2));

        // Match the 11 pt Fluent glyphs measured in a 42 px button at 150% scaling.
        var scale = diameter / 42f;
        graphics.ScaleTransform(scale, scale);
        var minimumStroke = 1f / scale;
        using var ink = new SolidBrush(foreground);
        using var path = new GraphicsPath();
        if (Text[0] == BrowserGlyphs.NewTab)
        {
            var stroke = Math.Max(1.2f, minimumStroke);
            path.FillMode = FillMode.Winding;
            path.AddRectangle(new RectangleF(-9, -stroke / 2, 18, stroke));
            path.AddRectangle(new RectangleF(-stroke / 2, -9, stroke, 18));
        }
        else
        {
            // Fill between concentric outlines to preserve fractional stroke widths.
            var stroke = Math.Max(1.4f, minimumStroke);
            ReadOnlySpan<float> centers = [-5.5f, 5.5f];
            foreach (var y in centers)
            {
                foreach (var x in centers)
                {
                    AddTile(path, x, y, 2.6f);
                    if (stroke < 2.6f)
                        AddTile(path, x, y, 2.6f - stroke);
                }
            }
        }
        graphics.FillPath(ink, path);
    }

    private static void AddTile(GraphicsPath path, float x, float y, float radius)
    {
        const float offset = 1.6f;
        var d = radius * 2;
        path.AddArc(x - offset - radius, y - offset - radius, d, d, 180, 90);
        path.AddArc(x + offset - radius, y - offset - radius, d, d, 270, 90);
        path.AddArc(x + offset - radius, y + offset - radius, d, d, 0, 90);
        path.AddArc(x - offset - radius, y + offset - radius, d, d, 90, 90);
        path.CloseFigure();
    }

    private void DrawCircularButton(Graphics graphics, Color restingColor, Color textColor)
    {
        graphics.Clear(restingColor);
        var diameter = Math.Max(1, Math.Min(ClientSize.Width, ClientSize.Height) - 2);
        if (Text is [BrowserGlyphs.NewTab or BrowserGlyphs.TabOverview])
        {
            var state = graphics.Save();
            try
            {
                DrawTabAction(graphics, textColor, diameter);
            }
            finally
            {
                graphics.Restore(state);
            }
            return;
        }

        var circle = new Rectangle(
            (ClientSize.Width - diameter) / 2,
            (ClientSize.Height - diameter) / 2,
            diameter,
            diameter);
        DrawCircularBackground(graphics, circle);

        TextRenderer.DrawText(
            graphics,
            Text,
            Font,
            circle,
            textColor,
            TextFormatFlags.HorizontalCenter
            | TextFormatFlags.VerticalCenter
            | TextFormatFlags.NoPadding
            | TextFormatFlags.NoPrefix);
    }

    protected override void OnPaint(PaintEventArgs args)
    {
        var restingColor = restingBackground ?? theme.BarBackground;
        var textColor = Enabled
            ? enabledForeground ?? theme.BarForeground
            : theme.DisabledForeground;

        if (circularHover)
        {
            DrawCircularButton(args.Graphics, restingColor, textColor);
            return;
        }

        var background = !Enabled
            ? restingColor
            : isPressed
                ? theme.ControlPressed
                : isHovered
                    ? theme.ControlHover
                    : restingColor;
        args.Graphics.Clear(background);

        TextRenderer.DrawText(
            args.Graphics,
            Text,
            Font,
            ClientRectangle,
            textColor,
            TextFormatFlags.HorizontalCenter
            | TextFormatFlags.VerticalCenter
            | TextFormatFlags.EndEllipsis
            | TextFormatFlags.NoPrefix);

        if (Focused && ShowFocusCues)
        {
            var focusBounds = ClientRectangle;
            focusBounds.Inflate(-2, -2);
            ControlPaint.DrawFocusRectangle(args.Graphics, focusBounds, textColor, background);
        }
    }

    private void DrawCircularButton(Graphics graphics, Color restingColor, Color textColor)
    {
        graphics.Clear(restingColor);
        var diameter = Math.Max(1, Math.Min(ClientSize.Width, ClientSize.Height) - 2);
        var circle = new Rectangle(
            (ClientSize.Width - diameter) / 2,
            (ClientSize.Height - diameter) / 2,
            diameter,
            diameter);
        graphics.PixelOffsetMode = PixelOffsetMode.Half;
        var centerByOutline = Text.Length == 1 && Text[0] is BrowserGlyphs.Reload or BrowserGlyphs.BookmarkStar
            or BrowserGlyphs.BookmarkStarFilled or BrowserGlyphs.Stop;

        if (Enabled && (isPressed || isHovered || isActive))
        {
            graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using var brush = new SolidBrush((isPressed || isActive) ? theme.ControlPressed : theme.ControlHover);
            graphics.FillEllipse(brush, circle);
        }

        if (centerByOutline)
        {
            DrawOutlineCenteredIcon(graphics, circle, textColor);
            return;
        }

        TextRenderer.DrawText(
            graphics,
            Text,
            Font,
            circle,
            textColor,
            TextFormatFlags.HorizontalCenter
            | TextFormatFlags.VerticalCenter
            | TextFormatFlags.NoPadding
            | TextFormatFlags.NoPrefix);
    }

    private void DrawOutlineCenteredIcon(Graphics graphics, Rectangle circle, Color color)
    {
        // Center the visible outline, independent of the font's side bearings and baseline.
        using var path = new GraphicsPath(FillMode.Winding);
        using var format = StringFormat.GenericTypographic;
        path.AddString(Text, Font.FontFamily, (int)Font.Style, Font.SizeInPoints * graphics.DpiY / 72f,
            PointF.Empty, format);
        var ink = path.GetBounds();
        using var translation = new Matrix();
        translation.Translate(
            circle.X + (circle.Width - ink.Width) / 2f - ink.X,
            circle.Y + (circle.Height - ink.Height) / 2f - ink.Y);
        path.Transform(translation);
        graphics.SmoothingMode = SmoothingMode.AntiAlias;
        using var brush = new SolidBrush(color);
        graphics.FillPath(brush, path);
    }
}

/// <summary>
/// One-pixel theme-painted border around a borderless TextBox: the system
/// FixedSingle border cannot follow the palette, this panel can. The border
/// switches to the accent while the inner box has focus. An optional
/// trailing control (the toolbar's bookmark star) docks inside the right
/// edge and the text area shrinks around it.
/// </summary>
internal sealed class BrowserThemedBorderPanel : Panel
{
    private readonly TextBox innerBox;
    private readonly Control? trailingControl;
    private readonly bool drawBorder;
    private BrowserTheme theme = BrowserTheme.Light;

    public BrowserThemedBorderPanel(TextBox innerBox, Control? trailingControl = null, bool drawBorder = true)
    {
        this.innerBox = innerBox;
        this.trailingControl = trailingControl;
        this.drawBorder = drawBorder;
        SetStyle(ControlStyles.OptimizedDoubleBuffer | ControlStyles.AllPaintingInWmPaint, true);
        Controls.Add(innerBox);
        if (trailingControl is not null)
        {
            Controls.Add(trailingControl);
        }

        innerBox.GotFocus += (_, _) => Invalidate();
        innerBox.LostFocus += (_, _) => Invalidate();
        Resize += (_, _) => LayoutInnerBox();
        LayoutInnerBox();
    }

    public void ApplyTheme(BrowserTheme theme)
    {
        this.theme = theme;
        BackColor = drawBorder ? theme.InputBackground : theme.TabActiveBackground;
        innerBox.BackColor = BackColor;
        innerBox.ForeColor = theme.InputForeground;
        LayoutInnerBox();
        Invalidate();
    }

    protected override void OnPaint(PaintEventArgs args)
    {
        base.OnPaint(args);
        if (!drawBorder)
            return;

        var borderColor = innerBox.Focused ? theme.Accent : theme.Border;
        var thickness = BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.BorderThickness, DeviceDpi);
        using var pen = new Pen(borderColor, thickness);
        var inset = thickness / 2f;
        args.Graphics.DrawRectangle(
            pen,
            inset,
            inset,
            Width - thickness,
            Height - thickness);
    }

    private void LayoutInnerBox()
    {
        var horizontalPadding = BrowserTheme.Metrics.Scale(8, DeviceDpi);
        var trailingWidth = 0;
        if (trailingControl is not null)
        {
            var borderThickness = BrowserTheme.Metrics.Scale(BrowserTheme.Metrics.BorderThickness, DeviceDpi);
            var side = Math.Max(0, Height - (borderThickness * 2));
            trailingControl.SetBounds(
                Math.Max(0, Width - borderThickness - side),
                borderThickness,
                side,
                side);
            trailingWidth = side;
        }

        innerBox.Location = new Point(
            horizontalPadding,
            Math.Max(0, (Height - innerBox.PreferredHeight) / 2));
        innerBox.Width = Math.Max(0, Width - (horizontalPadding * 2) - trailingWidth);
    }
}
