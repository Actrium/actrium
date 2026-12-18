namespace Actrium.Windows;

internal sealed partial class MainForm
{
    private sealed record FocusBookmark(BrowserFocusOrigin Origin, BrowserAddressFocus? Address);

    private FocusBookmark? overviewOrigin;
    private FocusBookmark? findOrigin;
    private FocusBookmark? fullScreenOrigin;

    private bool CanDirectFocus => Visible && Enabled && !Disposing && !IsDisposed
        && (ActiveForm == this || ContainsFocus);

    // Give focus back to the form before hiding or removing a focused surface.
    // Otherwise WinForms picks the next tab stop before DirectFocus runs.
    private void ReleaseSurfaceFocus(Control surface)
    {
        if (surface.ContainsFocus)
            ActiveControl = null;
    }

    private void HandleRendererShortcut(Message message)
    {
        if (message.WParam < 0 || message.WParam > int.MaxValue)
            return;
        var keys = (Keys)(int)message.WParam;
        if (activeTab?.RendererPresentation?.Content is { IsHandleCreated: true } content &&
            content.Handle == message.LParam && !content.Focused && ContentHasFocus(activeTab) &&
            ActrChildWindowPresentation.FocusShortcuts.Contains(keys))
            TryHandleAppShortcut(keys);
    }

    private FocusBookmark CaptureFocus()
    {
        var address = toolbar.CaptureAddressFocus();
        // A click gives the overview button focus before its Click event.
        var fromFind = findBar.ContainsFocus || (toolbar.OverviewButtonFocused && findBar.Visible && findOrigin is not null);
        var target = address is not null ? BrowserFocusTarget.Address
            : fromFind ? BrowserFocusTarget.Find : BrowserFocusTarget.Content;
        return new(new BrowserFocusOrigin(activeTab?.Id, target), address);
    }

    private void RestoreFocus(FocusBookmark? bookmark)
    {
        var target = bookmark?.Origin.Resolve(activeTab?.Id, findBar.Visible) ?? BrowserFocusTarget.Content;
        DirectFocus(target, bookmark);
    }

    private void DirectFocus(BrowserFocusTarget target, FocusBookmark? bookmark = null)
    {
        if (target == BrowserFocusTarget.Preserve || !CanDirectFocus
            || (overviewPanel.Visible && target != BrowserFocusTarget.Overview))
            return;

        switch (target)
        {
            case BrowserFocusTarget.Address:
                if (isFullScreen)
                    toolbar.Visible = true;
                if (bookmark?.Address is not { } address)
                    toolbar.FocusAddress();
                else if (!toolbar.RestoreAddressFocus(address) && !toolbar.AddressFocused)
                    goto case BrowserFocusTarget.Content;
                break;
            case BrowserFocusTarget.Overview:
                overviewPanel.Focus();
                break;
            case BrowserFocusTarget.Find:
                findBar.ShowAndFocus(selectAll: bookmark is null);
                break;
            case BrowserFocusTarget.Content:
                if (activeTab?.RendererPresentation is { } renderer)
                    renderer.RequestFocus();
                else if (activeTab?.IsShowingStartPage == true)
                    startPage.Focus();
                else
                    activeTab?.WebView.Focus();
                break;
        }
    }

    // Only transfer a live content focus when replacing a surface. A newer
    // toolbar, overlay or window interaction supersedes the original navigation.
    private bool ContentHasFocus(BrowserTab tab) =>
        activeTab == tab && !overviewPanel.Visible && CanDirectFocus &&
        (tab.RendererPresentation?.Content.ContainsFocus
            ?? (tab.IsShowingStartPage ? startPage.ContainsFocus : tab.WebView.ContainsFocus));
}
