using System.Drawing;

namespace Actrium.Windows;

/// <summary>
/// Pure grid geometry for the macOS-style tab overview canvas: each card
/// keeps the browsing viewport's aspect ratio, a floating title bar lives in
/// the gap above the card, and four cells or fewer collapse to a fixed 2x2
/// grid. Spacing scales with the viewport width the way the macOS overview
/// computes it. All inputs and outputs are device pixels at the caller's DPI;
/// base sizes resolve through <see cref="BrowserTheme.Metrics.Scale"/>.
/// Harness-linked: this file must stay WinForms-free.
/// </summary>
internal static class BrowserTabOverviewPolicy
{
    /// <summary>Floating title-bar height above each card at 96 DPI.</summary>
    public const int TitleBarHeightBase = 24;

    /// <summary>Gap between the floating title bar and the card top at 96 DPI.</summary>
    public const int TitleBarGapBase = 4;

    /// <summary>Floor for card width so degenerate viewports stay drawable at 96 DPI.</summary>
    public const int MinCardWidthBase = 120;

    // Four cells or fewer use a fixed 2x2 grid so a lone tab keeps a
    // thumbnail-sized card instead of filling the whole canvas.
    private const int InitialCapacity = 4;

    private const double FallbackAspect = 16.0 / 9.0;

    public static int TitleBarHeight(int dpi) => BrowserTheme.Metrics.Scale(TitleBarHeightBase, dpi);

    public static int TitleBarGap(int dpi) => BrowserTheme.Metrics.Scale(TitleBarGapBase, dpi);

    public static int MinCardWidth(int dpi) => BrowserTheme.Metrics.Scale(MinCardWidthBase, dpi);

    /// <summary>Default card height at the 16:9 fallback aspect (invalid viewport).</summary>
    public static int ThumbnailHeight(int cardWidth) =>
        Math.Max(1, (int)Math.Round(cardWidth / FallbackAspect));

    private readonly record struct Grid(
        int Columns,
        int Rows,
        int CardWidth,
        int CardHeight,
        int HorizontalMargin,
        int VerticalMargin,
        int HSpacing,
        int VSpacing);

    private static Grid Compute(int viewportWidth, int viewportHeight, int cellCount, int dpi)
    {
        if (cellCount <= 0)
        {
            return default;
        }

        var aspect = viewportHeight > 0
            ? (double)viewportWidth / viewportHeight
            : FallbackAspect;
        if (!double.IsFinite(aspect) || aspect <= 0)
        {
            aspect = FallbackAspect;
        }

        var titleBarHeight = TitleBarHeight(dpi);
        var minCardWidth = MinCardWidth(dpi);
        var forced2x2 = cellCount <= InitialCapacity;
        var effectiveCards = Math.Max(cellCount, InitialCapacity);

        // macOS spacing model: a base step scales with the viewport width,
        // the horizontal gap is the larger of it and 25, and the vertical
        // stride keeps room for the floating title bar above each card.
        var baseSpacing = Math.Max(BrowserTheme.Metrics.Scale(16, dpi), viewportWidth / (effectiveCards * 7.0));
        var hSpacing = Math.Max(BrowserTheme.Metrics.Scale(25, dpi), baseSpacing * 2.0);
        var vSpacing = baseSpacing + titleBarHeight;
        var verticalMargin = (baseSpacing * 1.25) + titleBarHeight + BrowserTheme.Metrics.Scale(15, dpi);

        var minColumns = forced2x2 ? 2 : 1;
        var maxColumns = forced2x2 ? 2 : cellCount;
        var hSpacingPx = (int)Math.Round(hSpacing);
        var bestColumns = minColumns;
        var bestWidth = 0.0;
        for (var columns = minColumns; columns <= maxColumns; columns++)
        {
            var candidateRows = forced2x2 ? 2 : (int)Math.Ceiling(cellCount / (double)columns);
            var cardWidthFromH = (viewportWidth - ((columns + 1) * hSpacing) - (0.5 * hSpacing)) / columns;
            var availableHeight = viewportHeight - (verticalMargin * 2);
            var cardHeightFromV = (availableHeight - ((candidateRows - 1) * vSpacing)) / candidateRows;
            var cardWidthFromV = cardHeightFromV * aspect;
            var candidate = Math.Min(cardWidthFromH, cardWidthFromV);

            // Cards never render narrower than minCardWidth, so a column count
            // whose minimum-width grid exceeds the viewport is not viable: the
            // panel scrolls vertically only, and the overflow would push the
            // right-hand cards (and the "+" tile) outside the viewport.
            var renderedWidth = Math.Max(Math.Ceiling(candidate), minCardWidth);
            var candidateGridWidth = (renderedWidth * columns) + ((columns - 1) * hSpacingPx);
            if (candidateGridWidth > viewportWidth)
            {
                continue;
            }

            if (candidate > bestWidth)
            {
                bestWidth = candidate;
                bestColumns = columns;
            }
        }

        var cardWidth = Math.Max((int)Math.Round(bestWidth), minCardWidth);
        var cardHeight = Math.Max(1, (int)Math.Round(cardWidth / aspect));
        var rows = forced2x2 ? 2 : (int)Math.Ceiling(cellCount / (double)bestColumns);

        var vSpacingPx = (int)Math.Round(vSpacing);
        var verticalMarginPx = (int)Math.Round(verticalMargin);
        var gridWidth = (bestColumns * cardWidth) + ((bestColumns - 1) * hSpacingPx);
        var horizontalMargin = Math.Max((viewportWidth - gridWidth) / 2, 0);

        return new Grid(bestColumns, rows, cardWidth, cardHeight,
            horizontalMargin, verticalMarginPx, hSpacingPx, vSpacingPx);
    }

    /// <summary>Columns for a viewport, accepting the viewport height for the aspect fit.</summary>
    public static int Columns(int viewportWidth, int viewportHeight, int cellCount, int dpi) =>
        Compute(viewportWidth, viewportHeight, cellCount, dpi).Columns;

    /// <summary>Card content width for the fitted layout.</summary>
    public static int CardWidth(int viewportWidth, int viewportHeight, int cellCount, int dpi) =>
        Compute(viewportWidth, viewportHeight, cellCount, dpi).CardWidth;

    /// <summary>Card content height for the fitted layout (width divided by the viewport aspect).</summary>
    public static int CardHeight(int viewportWidth, int viewportHeight, int cellCount, int dpi) =>
        Compute(viewportWidth, viewportHeight, cellCount, dpi).CardHeight;

    /// <summary>
    /// One rectangle per cell (tabs in order, then the "+" card), flowing
    /// left to right, top to bottom. Rectangles are card bodies; the floating
    /// title bar sits above each at <see cref="TitleBarHeight"/> +
    /// <see cref="TitleBarGap"/>.
    /// </summary>
    public static IReadOnlyList<Rectangle> CardRects(int viewportWidth, int viewportHeight, int cellCount, int dpi)
    {
        var grid = Compute(viewportWidth, viewportHeight, cellCount, dpi);
        if (cellCount <= 0 || grid.Columns <= 0)
        {
            return [];
        }

        var cardRects = new Rectangle[cellCount];
        for (var cellIndex = 0; cellIndex < cellCount; cellIndex++)
        {
            var column = cellIndex % grid.Columns;
            var row = cellIndex / grid.Columns;
            cardRects[cellIndex] = new Rectangle(
                grid.HorizontalMargin + (column * (grid.CardWidth + grid.HSpacing)),
                grid.VerticalMargin + (row * (grid.CardHeight + grid.VSpacing)),
                grid.CardWidth,
                grid.CardHeight);
        }

        return cardRects;
    }

    /// <summary>Scrollable grid height including the top and bottom title-bar margins.</summary>
    public static int ContentHeight(int viewportWidth, int viewportHeight, int cellCount, int dpi)
    {
        var grid = Compute(viewportWidth, viewportHeight, cellCount, dpi);
        if (cellCount <= 0 || grid.Rows <= 0)
        {
            return 0;
        }

        return (grid.VerticalMargin * 2) + (grid.Rows * grid.CardHeight) + ((grid.Rows - 1) * grid.VSpacing);
    }
}
