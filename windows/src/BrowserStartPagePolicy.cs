namespace Actrium.Windows;

internal static class BrowserStartPagePolicy
{
    public const string Title = "Start Page";

    public static BrowserStartPageContent Create(
        IReadOnlyList<BrowserBookmarkItemSnapshot> bookmarks,
        IReadOnlyList<BrowserHistoryItemSnapshot> history)
    {
        var favorites = new List<BrowserStartPageItem>();
        foreach (var item in bookmarks)
        {
            if (BrowserBookmarkStore.TryNormalizeBookmarkAddress(item.Address, out var address))
            {
                var label = GetDisplayLabel(item.Title, address);
                favorites.Add(new BrowserStartPageItem(item.Title, label, address));
            }
            if (favorites.Count == 16)
                break;
        }

        var recent = new List<BrowserStartPageItem>();
        foreach (var item in history)
        {
            if (BrowserHistoryStore.TryNormalizeHistoryAddress(item.Address, out var address))
            {
                var label = GetDisplayLabel(item.Title, address);
                recent.Add(new BrowserStartPageItem(item.Title, label, address));
            }
            if (recent.Count == 10)
                break;
        }

        return new BrowserStartPageContent(favorites, recent);
    }

    private static string GetDisplayLabel(string title, string address) =>
        string.IsNullOrWhiteSpace(title) ? address : title.Trim();
}

internal sealed record BrowserStartPageItem(string Title, string Label, string Address);

internal sealed record BrowserStartPageContent(
    IReadOnlyList<BrowserStartPageItem> Favorites,
    IReadOnlyList<BrowserStartPageItem> Recent)
{
    public bool IsEmpty => Favorites.Count == 0 && Recent.Count == 0;
}
