using System.Drawing;
using System.Drawing.Drawing2D;
using System.Windows.Forms;

namespace Actrium.Windows;

/// <summary>
/// Popover editor for a tab group, matching macOS RootContentViewController.groupEditor:
/// - Group name input field (commits on Enter or dismiss)
/// - 9 pastel circular color swatches with selected ring
/// - Divider + New Tab in Group / Ungroup / Close Group actions
/// </summary>
internal static class BrowserTabGroupEditor
{
    public static void Show(
        Control anchor,
        Point location,
        BrowserTabGroupHeader group,
        BrowserTheme theme,
        Action<string?, BrowserTabGroupColor?> onUpdate,
        Action onNewTabInGroup,
        Action onUngroup,
        Action onCloseGroup)
    {
        var dpi = anchor.DeviceDpi;
        int S(int v) => BrowserTheme.Metrics.Scale(v, dpi);

        var selectedColor = group.Color;
        var currentName = group.Name;
        var committed = false;

        var panel = new Panel
        {
            BackColor = theme.BarBackground,
            Padding = new Padding(S(16)),
            Size = new Size(S(256), S(210)),
        };

        var nameBox = new TextBox
        {
            Text = group.Name,
            PlaceholderText = "Group name",
            Font = BrowserThemeManager.Instance.GetUiFont(dpi),
            BackColor = theme.TabActiveBackground,
            ForeColor = theme.BarForeground,
            BorderStyle = BorderStyle.FixedSingle,
            Bounds = new Rectangle(S(16), S(16), S(224), S(28)),
        };
        panel.Controls.Add(nameBox);

        var swatchPanel = new SwatchRowPanel(selectedColor, theme, dpi, color =>
        {
            selectedColor = color;
            onUpdate(null, color);
        })
        {
            Bounds = new Rectangle(S(12), S(56), S(232), S(28)),
        };
        panel.Controls.Add(swatchPanel);

        var divider = new Panel
        {
            BackColor = theme.Border,
            Bounds = new Rectangle(S(16), S(96), S(224), 1),
        };
        panel.Controls.Add(divider);

        var dropDown = new ToolStripDropDown
        {
            AutoClose = true,
            Padding = Padding.Empty,
            Margin = Padding.Empty,
            BackColor = theme.BarBackground,
        };

        void CommitNameIfNeeded()
        {
            if (committed)
                return;
            committed = true;
            var trimmed = nameBox.Text.Trim();
            if (trimmed != currentName)
                onUpdate(trimmed, null);
        }

        Button MakeActionButton(string text, int y, Color foreColor, Action click)
        {
            var btn = new Button
            {
                Text = text,
                FlatStyle = FlatStyle.Flat,
                TextAlign = ContentAlignment.MiddleLeft,
                Font = BrowserThemeManager.Instance.GetUiFont(dpi),
                ForeColor = foreColor,
                BackColor = theme.BarBackground,
                Bounds = new Rectangle(S(12), y, S(232), S(30)),
                Cursor = Cursors.Hand,
                Padding = new Padding(S(4), 0, 0, 0),
            };
            btn.FlatAppearance.BorderSize = 0;
            btn.FlatAppearance.MouseOverBackColor = theme.ControlHover;
            btn.FlatAppearance.MouseDownBackColor = theme.ControlHover;
            btn.Click += (_, _) => click();
            return btn;
        }

        panel.Controls.Add(MakeActionButton("New Tab in Group", S(106), theme.BarForeground, () =>
        {
            CommitNameIfNeeded();
            dropDown.Close();
            onNewTabInGroup();
        }));

        panel.Controls.Add(MakeActionButton("Ungroup", S(138), theme.BarForeground, () =>
        {
            committed = true;
            dropDown.Close();
            onUngroup();
        }));

        panel.Controls.Add(MakeActionButton("Close Group", S(170), Color.FromArgb(220, 53, 69), () =>
        {
            committed = true;
            dropDown.Close();
            onCloseGroup();
        }));

        nameBox.KeyDown += (_, args) =>
        {
            if (args.KeyCode == Keys.Enter)
            {
                args.SuppressKeyPress = true;
                CommitNameIfNeeded();
                dropDown.Close();
            }
            else if (args.KeyCode == Keys.Escape)
            {
                committed = true;
                dropDown.Close();
            }
        };

        var host = new ToolStripControlHost(panel)
        {
            Margin = Padding.Empty,
            Padding = Padding.Empty,
            AutoSize = false,
            Size = panel.Size,
        };
        dropDown.Items.Add(host);
        dropDown.Closed += (_, _) => CommitNameIfNeeded();
        dropDown.Opened += (_, _) =>
        {
            nameBox.Focus();
            nameBox.SelectAll();
        };
        dropDown.Show(anchor, location);
    }

    private sealed class SwatchRowPanel : Control
    {
        private readonly BrowserTheme theme;
        private readonly int dpi;
        private readonly Action<BrowserTabGroupColor> onSelect;
        private BrowserTabGroupColor selected;

        public SwatchRowPanel(
            BrowserTabGroupColor initial,
            BrowserTheme theme,
            int dpi,
            Action<BrowserTabGroupColor> onSelect)
        {
            selected = initial;
            this.theme = theme;
            this.dpi = dpi;
            this.onSelect = onSelect;
            Cursor = Cursors.Hand;
            SetStyle(ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer
                | ControlStyles.AllPaintingInWmPaint | ControlStyles.ResizeRedraw, true);
        }

        private int S(int v) => BrowserTheme.Metrics.Scale(v, dpi);

        private Rectangle SwatchBounds(int index)
        {
            var size = S(18);
            var gap = S(7);
            var x = S(4) + index * (size + gap);
            var y = (Height - size) / 2;
            return new Rectangle(x, y, size, size);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using var bg = new SolidBrush(theme.BarBackground);
            e.Graphics.FillRectangle(bg, ClientRectangle);

            for (var i = 0; i < BrowserTabGroupColors.All.Length; i++)
            {
                var color = BrowserTabGroupColors.All[i];
                var rect = SwatchBounds(i);
                using var fill = new SolidBrush(BrowserTabGroupColors.ToColor(color));
                e.Graphics.FillEllipse(fill, rect);

                if (color == selected)
                {
                    var ring = Rectangle.Inflate(rect, S(3), S(3));
                    using var pen = new Pen(theme.BarForeground, Math.Max(1.5f, S(2)));
                    e.Graphics.DrawEllipse(pen, ring);
                }
            }
        }

        protected override void OnMouseDown(MouseEventArgs e)
        {
            base.OnMouseDown(e);
            if (e.Button != MouseButtons.Left)
                return;
            for (var i = 0; i < BrowserTabGroupColors.All.Length; i++)
            {
                var hit = Rectangle.Inflate(SwatchBounds(i), S(3), S(3));
                if (hit.Contains(e.Location))
                {
                    selected = BrowserTabGroupColors.All[i];
                    Invalidate();
                    onSelect(selected);
                    return;
                }
            }
        }
    }
}
