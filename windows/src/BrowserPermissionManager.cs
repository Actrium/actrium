using System.Windows.Forms;
using Microsoft.Web.WebView2.Core;

namespace Actrium.Windows;

internal sealed class BrowserPermissionManager
{
    private readonly IWin32Window owner;
    private readonly Action<string> setStatus;

    public BrowserPermissionManager(IWin32Window owner, Action<string> setStatus)
    {
        this.owner = owner;
        this.setStatus = setStatus;
    }

    public void HandlePermissionRequested(CoreWebView2PermissionRequestedEventArgs args)
    {
        args.Handled = true;
        var prompt = BrowserPermissionPolicy.BuildPrompt(args.PermissionKind.ToString(), args.Uri);
        var allow = new TaskDialogButton(BrowserStrings.Get("permission.button.allow"));
        var deny = new TaskDialogButton(BrowserStrings.Get("permission.button.dontAllow"));
        var dialog = new TaskDialogPage
        {
            Caption = BrowserStrings.Get("permission.request.caption"),
            Heading = prompt.Title,
            Text = prompt.Message,
            AllowCancel = true,
            DefaultButton = deny,
        };
        dialog.Buttons.Add(allow);
        dialog.Buttons.Add(deny);

        var clicked = TaskDialog.ShowDialog(owner.Handle, dialog);
        if (clicked == allow)
        {
            args.State = CoreWebView2PermissionState.Allow;
            setStatus($"Allowed {prompt.PermissionLabel} for {prompt.Origin}");
            return;
        }

        args.State = CoreWebView2PermissionState.Deny;
        setStatus($"Blocked {prompt.PermissionLabel} for {prompt.Origin}");
    }
}
