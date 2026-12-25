namespace Actrium.Windows;

internal sealed record BrowserAddressFocus(Guid TabId, long Revision, string? Draft, int Start, int Length, bool SelectAll);

/// <summary>Tracks the current tab's latest URL independently of a user's unsubmitted text.</summary>
internal sealed class BrowserAddressEditState
{
    private Guid? tabId;
    // A focus bookmark survives blur and URL changes, but not another edit or tab binding.
    private long revision;
    private string address = "";
    private string displayText = "";
    private string? draft;
    private string? beforeComposition;
    private readonly Dictionary<Guid, string> tabDrafts = new();

    public bool IsEditing => draft is not null;
    public bool IsComposing => beforeComposition is not null;
    public string Text => draft ?? address;

    public string GetText(bool focused) => focused || IsEditing ? Text : displayText;

    public void Bind(Guid? tab, string currentAddress, string? appTitle = null, string? pendingAddress = null)
    {
        if (tabId != tab)
        {
            if (tabId is { } previousTab)
            {
                if (!string.IsNullOrWhiteSpace(draft) && draft != address)
                    tabDrafts[previousTab] = draft;
                else
                    tabDrafts.Remove(previousTab);
            }
            revision++;
            beforeComposition = null;
            draft = tab is { } nextTab && tabDrafts.TryGetValue(nextTab, out var saved) ? saved : null;
        }
        tabId = tab;
        address = NavigationPolicy.GetAddressBarText(currentAddress, pendingAddress);
        displayText = GetDisplayText(address, pendingAddress is null ? appTitle : null);
    }

    private static string GetDisplayText(string address, string? appTitle)
    {
        if (NavigationPolicy.IsInternalAddress(address))
            return address;
        if (!string.IsNullOrWhiteSpace(appTitle))
            return appTitle;
        if (!Uri.TryCreate(address, UriKind.Absolute, out var uri) || uri.Scheme is not ("http" or "https"))
            return address;
        var host = uri.Host;
        return host.Length > 4 && host.StartsWith("www.", StringComparison.OrdinalIgnoreCase) ? host[4..] : host;
    }

    public void Edit(string text)
    {
        if (!IsComposing)
        {
            revision++;
            draft = text;
        }
    }

    public void BeginComposition(string text) => beforeComposition ??= text;

    public void EndComposition(string text)
    {
        // Intermediate changes may be undone by the IME when the user cancels.
        var original = beforeComposition;
        beforeComposition = null;
        if (original is not null && original != text)
            Edit(text);
    }

    public void EndEdit()
    {
        beforeComposition = null;
        draft = null;
        if (tabId is { } id)
            tabDrafts.Remove(id);
    }

    public BrowserAddressFocus? Capture(int start, int length) =>
        tabId is { } id ? new(id, revision, draft, start, length, start == 0 && length > 0 && length == Text.Length) : null;

    public bool TryRestore(BrowserAddressFocus saved)
    {
        if (saved.TabId != tabId || saved.Revision != revision || IsComposing)
            return false;
        if (IsEditing && draft != saved.Draft)
            return false;
        draft = saved.Draft;
        return true;
    }
}
