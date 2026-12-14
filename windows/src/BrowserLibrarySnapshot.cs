using System.Globalization;
using System.Text.Json.Serialization;

namespace Actrium.Windows;

internal sealed record BrowserLibraryItem(
    string Id,
    string Title,
    [property: JsonPropertyName("appURL")] string AppUrl,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] long? VisitTime = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] long? CreatedAt = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] BrowserLibraryVisitDay? VisitDay = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? VisitTimeLabel = null,
    [property: JsonIgnore] string? VisitId = null);

internal sealed record BrowserLibraryVisitDay(string Key, string Title);
internal sealed record BrowserLibraryPage(int Index, int Count);

internal sealed record BrowserLibrarySnapshot(IReadOnlyList<BrowserLibraryItem> Items, BrowserLibraryPage? Page)
{
    public const string HistoryTitle = "History";
    public const string BookmarksTitle = "Bookmarks";
    private const int HistoryPageSize = 200;
    private const long MaxUnixSeconds = 253402300799;

    public string Kind => Page is null ? "bookmarks" : "history";
    public long Revision { get; init; }

    public static BrowserLibrarySnapshot History(IReadOnlyList<BrowserHistoryVisit> visits, int requestedPage)
    {
        var visible = new List<BrowserHistoryVisit>(visits.Count);
        foreach (var visit in visits)
        {
            if (TryNormalizeItemAddress(visit.Address, out var address))
                visible.Add(visit with { Address = address });
        }

        var count = Math.Max(0, visible.Count - 1) / HistoryPageSize + 1;
        var index = Math.Clamp(requestedPage, 0, count - 1);
        var today = DateTime.Today;
        var items = visible.Skip(index * HistoryPageSize).Take(HistoryPageSize)
            .Select(visit => HistoryItem(visit, today)).ToArray();
        return new BrowserLibrarySnapshot(items, new BrowserLibraryPage(index, count));
    }

    public static BrowserLibrarySnapshot Bookmarks(IReadOnlyList<BrowserBookmarkItemSnapshot> bookmarks)
    {
        var items = new List<BrowserLibraryItem>(bookmarks.Count);
        foreach (var bookmark in bookmarks.OrderByDescending(item => item.CreatedAtUnixSeconds))
        {
            if (TryNormalizeItemAddress(bookmark.Address, out var address))
                items.Add(new BrowserLibraryItem(address, bookmark.Title, address,
                    CreatedAt: UnixMilliseconds(bookmark.CreatedAtUnixSeconds)));
        }
        return new BrowserLibrarySnapshot(items, null);
    }

    private static BrowserLibraryItem HistoryItem(BrowserHistoryVisit visit, DateTime today)
    {
        // Windows Hermes crashes when Intl date formatting resolves the default locale.
        var timestamp = UnixMilliseconds(visit.VisitedAtUnixSeconds);
        var time = DateTimeOffset.FromUnixTimeMilliseconds(timestamp).LocalDateTime;
        var day = time.ToLongDateString();
        if (time.Date == today)
            day = $"Today – {day}";
        else if (time.Date == today.AddDays(-1))
            day = $"Yesterday – {day}";

        var key = time.Date.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);
        return new BrowserLibraryItem(visit.Id is { } id ? $"visit:{id}" : $"address:{visit.Address}",
            visit.Title, visit.Address, VisitTime: timestamp, VisitDay: new BrowserLibraryVisitDay(key, day),
            VisitTimeLabel: time.ToShortTimeString(), VisitId: visit.Id);
    }

    private static bool TryNormalizeItemAddress(string address, out string normalized)
    {
        normalized = string.Empty;
        return Uri.TryCreate(address, UriKind.Absolute, out _)
            && BrowserHistoryStore.TryNormalizeHistoryAddress(address, out normalized);
    }

    private static long UnixMilliseconds(long seconds) => Math.Clamp(seconds, 0, MaxUnixSeconds) * 1000;
}
