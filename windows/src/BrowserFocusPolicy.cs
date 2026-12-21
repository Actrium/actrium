namespace Actrium.Windows;

internal enum TabActivation { Select, NewBlank, Background }
internal enum BrowserFocusTarget { Preserve, Address, Content, Find, Overview }

internal readonly record struct BrowserFocusOrigin(Guid? TabId, BrowserFocusTarget Target)
{
    public BrowserFocusTarget Resolve(Guid? activeId, bool findVisible)
    {
        if (TabId != activeId || (Target == BrowserFocusTarget.Find && !findVisible))
            return BrowserFocusTarget.Content;
        return Target;
    }
}

internal static class BrowserFocusPolicy
{
    // A deferred window.open must not supersede a tab switch or an address edit.
    public static TabActivation ForPopup(bool foreground, bool pageFocused, bool userInitiated) =>
        foreground && (pageFocused || userInitiated) ? TabActivation.Select : TabActivation.Background;

    public static BrowserFocusTarget OnActivation(TabActivation activation, bool overviewVisible, bool windowActive)
    {
        if (!windowActive || overviewVisible || activation == TabActivation.Background)
            return BrowserFocusTarget.Preserve;

        return activation == TabActivation.NewBlank ? BrowserFocusTarget.Address : BrowserFocusTarget.Content;
    }
}
