using System.Drawing;

namespace Actrium.Windows;

internal static class BrowserToolbarLayoutPolicy
{
    public static int ButtonWidth(int dpi) => BrowserTheme.Metrics.Scale(30, dpi);
    public static int ButtonGap(int dpi) => BrowserTheme.Metrics.Scale(8, dpi);
    public static int EdgePadding(int dpi) => BrowserTheme.Metrics.Scale(8, dpi);
    public static int TabGap(int dpi) => BrowserTheme.Metrics.Scale(4, dpi);

    public static int TabStripWidth(int toolbarWidth, int dpi)
    {
        const int actionCount = 2; // New Tab, Tab Overview
        return Math.Max(0, toolbarWidth - (2 * EdgePadding(dpi))
            - actionCount * (ButtonWidth(dpi) + ButtonGap(dpi)));
    }

    public static int[] TabWidths(IReadOnlyList<int> preferredWidths, int activeIndex, int viewportWidth, int dpi)
    {
        var widths = new int[preferredWidths.Count];
        if (widths.Length == 0)
            return widths;

        var compactWidths = new int[widths.Length];
        var maxWidth = BrowserTheme.Metrics.Scale(230, dpi);
        var activeMaxWidth = BrowserTheme.Metrics.Scale(310, dpi);
        var preferredMinimum = BrowserTheme.Metrics.Scale(88, dpi);
        for (var index = 0; index < widths.Length; index++)
        {
            var active = index == activeIndex;
            widths[index] = active ? activeMaxWidth : Math.Clamp(preferredWidths[index], preferredMinimum, maxWidth);
            compactWidths[index] = BrowserTheme.Metrics.Scale(active ? 230 : 68, dpi);
        }

        var preferredTotal = widths.Sum();
        var compactTotal = compactWidths.Sum();
        var available = viewportWidth - (widths.Length - 1) * TabGap(dpi);
        if (available >= preferredTotal)
            return widths;
        if (available <= compactTotal)
            return compactWidths;

        var compression = (double)(preferredTotal - available) / (preferredTotal - compactTotal);
        var compressible = 0;
        var previousReduction = 0;
        for (var index = 0; index < widths.Length; index++)
        {
            compressible += widths[index] - compactWidths[index];
            var reduction = (int)Math.Round(compressible * compression);
            widths[index] -= reduction - previousReduction;
            previousReduction = reduction;
        }
        return widths;
    }

    public static int RevealOffset(int offset, int viewportWidth, int contentWidth, Rectangle tab)
    {
        if (tab.Left < offset || tab.Width >= viewportWidth)
            offset = tab.Left;
        else if (tab.Right > offset + viewportWidth)
            offset = tab.Right - viewportWidth;
        return Math.Clamp(offset, 0, Math.Max(0, contentWidth - viewportWidth));
    }

    public static int DropIndex(IReadOnlyList<Rectangle> slots, int sourceIndex, int pointerX)
    {
        var target = 0;
        for (var index = 0; index < slots.Count; index++)
        {
            if (index == sourceIndex)
                continue;
            if (pointerX < slots[index].Left + slots[index].Width / 2)
                break;
            target++;
        }
        return target;
    }

    // ---- macOS #589 accordion fold model ---------------------------------
    // Overflowing tabs are pinned at a strip edge and the tabs accumulated
    // behind them are indicated by 1px-spaced "C" side contours (up to a 5px
    // span), mirroring the macOS overview accordion.

    public static int EdgeInset(int dpi) => BrowserTheme.Metrics.Scale(2, dpi);

    public static int StackCapWidth(int dpi) => BrowserTheme.Metrics.Scale(18, dpi);

    /// <summary>Offset that centers a tab in the viewport, clamped to the content.</summary>
    public static int CenterOffset(int contentWidth, int viewportWidth, Rectangle tab)
    {
        var centered = tab.Left + (tab.Width / 2) - (viewportWidth / 2);
        return Math.Clamp(centered, 0, Math.Max(0, contentWidth - viewportWidth));
    }

    /// <summary>A folded tab pinned at the strip edge; <see cref="Index"/> is its slot.</summary>
    public readonly record struct FoldEdge(bool Leading, int Index, int OffsetX, int StackDepth);

    /// <summary>The tab crossing the leading edge (or null), with how many tabs it stacks.</summary>
    /// <remarks>
    /// A fold exists only while a tab is actually clipped by the viewport.
    /// The first slot sits at x = 0 at the start of the scroll range, so the
    /// edge inset must not be used as the clipping boundary: it would mark a
    /// fully visible first tab as folded (and its click as a reveal) even when
    /// the whole strip fits.
    /// </remarks>
    public static FoldEdge? LeadingFold(IReadOnlyList<Rectangle> visibleSlots, int dpi)
    {
        var inset = EdgeInset(dpi);
        for (var index = 0; index < visibleSlots.Count; index++)
        {
            var slot = visibleSlots[index];
            if (slot.Right <= 0)
            {
                continue; // fully hidden to the left
            }
            if (slot.Left < 0)
            {
                return new FoldEdge(Leading: true, index, inset - slot.Left, StackDepth: index + 1);
            }
            break; // first fully visible tab
        }
        return null;
    }

    /// <summary>The tab crossing the trailing edge (or null), with how many tabs it stacks.</summary>
    /// <remarks>Same clipping rule as <see cref="LeadingFold"/>: at the end of
    /// the scroll range the last slot's right edge sits exactly on the
    /// viewport edge and must not fold.</remarks>
    public static FoldEdge? TrailingFold(IReadOnlyList<Rectangle> visibleSlots, int viewportWidth, int dpi)
    {
        var inset = EdgeInset(dpi);
        for (var index = visibleSlots.Count - 1; index >= 0; index--)
        {
            var slot = visibleSlots[index];
            if (slot.Left >= viewportWidth)
            {
                continue; // fully hidden to the right
            }
            if (slot.Right > viewportWidth)
            {
                return new FoldEdge(Leading: false, index, viewportWidth - inset - slot.Right, visibleSlots.Count - index);
            }
            break; // first fully visible tab
        }
        return null;
    }

    /// <summary>The pinned rectangle of a folded tab: its slot moved to the edge inset.</summary>
    public static Rectangle PinnedTabBounds(Rectangle slot, FoldEdge fold) =>
        new(slot.X + fold.OffsetX, slot.Y, slot.Width, slot.Height);

    /// <summary>
    /// The part of a folded tab that belongs to the fold: its pinned rectangle
    /// clipped where the adjacent tab — the next slot for a leading fold, the
    /// previous slot for a trailing fold — is still on screen. The pinned tab
    /// can extend under its neighbour; only the strip the neighbour leaves
    /// exposed is painted and hit-tested as the fold, so the fully visible
    /// neighbour keeps the rest of its own click target.
    /// </summary>
    public static Rectangle FoldedTabBounds(IReadOnlyList<Rectangle> visibleSlots, FoldEdge fold)
    {
        if (fold.Index < 0 || fold.Index >= visibleSlots.Count)
        {
            return Rectangle.Empty;
        }

        var pinned = PinnedTabBounds(visibleSlots[fold.Index], fold);
        if (fold.Leading)
        {
            if (fold.Index + 1 >= visibleSlots.Count)
            {
                return pinned;
            }

            var neighbourLeft = visibleSlots[fold.Index + 1].Left;
            if (neighbourLeft >= pinned.Right)
            {
                return pinned;
            }

            var exposedRight = Math.Max(pinned.Left, Math.Min(pinned.Right, neighbourLeft));
            return Rectangle.FromLTRB(pinned.Left, pinned.Top, exposedRight, pinned.Bottom);
        }

        if (fold.Index <= 0)
        {
            return pinned;
        }

        var neighbourRight = visibleSlots[fold.Index - 1].Right;
        if (neighbourRight <= pinned.Left)
        {
            return pinned;
        }

        var exposedLeft = Math.Max(pinned.Left, Math.Min(pinned.Right, neighbourRight));
        return Rectangle.FromLTRB(exposedLeft, pinned.Top, pinned.Right, pinned.Bottom);
    }

    /// <summary>
    /// One point per accumulated layer up to a five-point span, then even
    /// subpixel steps inside the same span for deeper stacks.
    /// </summary>
    public static double[] StackOffsets(int stackDepth, int dpi)
    {
        var depth = Math.Max(0, stackDepth);
        var rendered = Math.Min(depth, 32);
        if (rendered == 0)
        {
            return [];
        }

        var spread = Math.Min(depth, BrowserTheme.Metrics.Scale(5, dpi));
        var step = (double)spread / rendered;
        var offsets = new double[rendered];
        for (var index = 0; index < rendered; index++)
        {
            offsets[index] = step * (index + 1);
        }
        return offsets;
    }
}
