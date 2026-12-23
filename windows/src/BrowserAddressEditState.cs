namespace Actrium.Windows;

internal sealed record BrowserAddressFocus(Guid TabId, long Revision, string? Draft, int Start, int Length, bool SelectAll);

/// <summary>Tracks the current tab's latest URL independently of a user's unsubmitted text.</summary>
internal sealed class BrowserAddressEditState
{
    private Guid? tabId;
    // A focus bookmark survives blur and URL changes, but not another edit or tab binding.
    private long revision;
    private string address = "";
    private string? draft;
    private string? beforeComposition;

    public bool IsEditing => draft is not null;
    public bool IsComposing => beforeComposition is not null;
    public string Text => draft ?? address;

    public void Bind(Guid? tab, string displayAddress)
    {
        if (tabId != tab)
        {
            revision++;
            EndEdit();
        }
        tabId = tab;
        address = displayAddress;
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
    }

    public BrowserAddressFocus? Capture(int start, int length) =>
        tabId is { } id ? new(id, revision, draft, start, length, start == 0 && length > 0 && length == Text.Length) : null;

    public bool TryRestore(BrowserAddressFocus saved)
    {
        if (saved.TabId != tabId || saved.Revision != revision || IsEditing || IsComposing)
            return false;
        draft = saved.Draft;
        return true;
    }
}
