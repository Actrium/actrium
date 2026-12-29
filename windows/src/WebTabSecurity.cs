using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using Microsoft.Web.WebView2.Core;

namespace Actrium.Windows;

internal sealed class WebTabSecurity(CoreWebView2 view, BrowserTab tab, Action changed)
{
    private ulong? observed;
    private CoreWebView2DevToolsProtocolEventReceiver? receiver;

    private bool IsCurrent(ulong id) => tab.WebNavigationId == id && !tab.WebView.IsDisposed
        && tab.WebView.CoreWebView2 == view && !tab.IsNavigating && !tab.IsShowingErrorPage
        && !tab.IsShowingStartPage && tab.RendererPresentation is null
        && string.Equals(tab.Address, view.Source, StringComparison.Ordinal);

    public async Task ObserveAsync(ulong id)
    {
        observed = null;
        try
        {
            if (receiver is null)
            {
                receiver = view.GetDevToolsProtocolEventReceiver("Security.visibleSecurityStateChanged");
                receiver.DevToolsProtocolEventReceived += OnSecurityChanged;
            }
            else
            {
                // Enabling the domain replays the current document's state only on a fresh subscription.
                await view.CallDevToolsProtocolMethodAsync("Security.disable", "{}");
            }
            if (!IsCurrent(id)) return;
            observed = id;
            await view.CallDevToolsProtocolMethodAsync("Security.enable", "{}");
        }
        catch (Exception error) when (error is COMException or ArgumentException or InvalidOperationException or NotSupportedException)
        {
            if (observed == id) observed = null;
            Trace.TraceWarning("Cannot observe WebView2 security: {0}", error.Message);
        }
    }

    private void OnSecurityChanged(object? sender, CoreWebView2DevToolsProtocolEventReceivedEventArgs args)
    {
        if (observed is not ulong id || !IsCurrent(id)) return;
        BrowserTabSecurityState state;
        try
        {
            state = TabSecurity.VisibleSecurity(args.ParameterObjectAsJson);
        }
        catch (Exception error) when (error is JsonException or KeyNotFoundException or InvalidOperationException)
        {
            Trace.TraceWarning("Invalid WebView2 security report: {0}", error.Message);
            state = BrowserTabSecurityState.Unknown;
        }
        if (state == tab.WebVerdict) return;
        tab.WebVerdict = state;
        changed();
    }
}
