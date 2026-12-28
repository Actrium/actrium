using System.Reflection;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

internal static partial class Program
{
    private static async Task VerifyInitializationFailureAsync(Form form, string firstPage, string nextPage)
    {
        var type = form.GetType();
        object Add(string url) => type.GetMethod("AddTab", PrivateInstance)!.Invoke(form, [url, null])!;
        var failed = Add(firstPage);
        var healthy = Add(nextPage);
        var oldView = (WebView2)Value(failed, "WebView")!;
        // WebView2 rejects a second initialization with a different environment.
        var folder = Path.Combine(Path.GetDirectoryName(new Uri(firstPage).LocalPath)!, "other-profile");
        var other = await CoreWebView2Environment.CreateAsync(userDataFolder: folder);
        await oldView.EnsureCoreWebView2Async(other);
        var background = Add(firstPage);
        background.GetType().GetProperty("Title")!.SetValue(background, "Saved title");
        await ((WebView2)Value(background, "WebView")!).EnsureCoreWebView2Async(other);
        var initial = Array.CreateInstance(failed.GetType(), 3);
        initial.SetValue(failed, 0);
        initial.SetValue(background, 1);
        initial.SetValue(healthy, 2);
        await (Task)type.GetMethod("OpenInitialTabsAsync", PrivateInstance)!.Invoke(form, [initial, 0, false])!;
        var next = (WebView2)Value(healthy, "WebView")!;
        await WaitForAsync(() => next.Source?.AbsoluteUri == nextPage, "A failing tab blocked its sibling.");
        if (!oldView.IsDisposed || Value(failed, "HostMessageBridge") is not null ||
            Value(failed, "InitialAddress") as string != firstPage ||
            type.GetField("activeTab", PrivateInstance)!.GetValue(form) != failed)
            throw new InvalidOperationException("The failed tab did not retain its navigation and selection.");
        var error = (Control)Value(failed, "InitializationError")!;
        VerifyFailureAppearance(form, failed, background, error);
        if (!ReloadButton(form).Enabled)
            throw new InvalidOperationException("Reload was disabled for a failed tab with a pending file address.");
        var retry = error.Controls.OfType<Button>().Single();
        if (!retry.Visible)
            throw new InvalidOperationException("Retry was not visible on the selected tab.");
        retry.PerformClick();
        await WaitForAsync(() => ((WebView2)Value(failed, "WebView")!).Source?.AbsoluteUri == firstPage &&
            Value(failed, "HostMessageBridge") is not null, "Reload did not recover the failed tab.");
        var backgroundError = (Control)Value(background, "InitializationError")!;
        if (backgroundError.Visible)
            throw new InvalidOperationException("An inactive error page covered the selected tab.");
        type.GetMethod("ActivateTab", PrivateInstance)!.Invoke(form, [Value(background, "Id")]);
        await NavigateAfterFailureAsync(form, background, nextPage);
        if (!error.IsDisposed)
            throw new InvalidOperationException("A retry retained the old error panel.");
        Console.WriteLine("[ok] Failed foreground and background tabs recover independently");
        await VerifyStartPageFailureAsync(form, other, nextPage);
        await VerifyBridgeFailureAsync(form, nextPage);
        VerifyMissingRuntime(form);
    }

    private static void VerifyMissingRuntime(Form form)
    {
        var type = form.GetType();
        var tab = type.GetMethod("AddTab", PrivateInstance)!.Invoke(form, ["https://example.org/", null])!;
        type.GetMethod("ActivateTab", PrivateInstance)!.Invoke(form, [Value(tab, "Id")]);
        // Inject the SDK exception without removing the system runtime required by this probe.
        type.GetMethod("ShowTabInitializationError", PrivateInstance)!
            .Invoke(form, [tab, new WebView2RuntimeNotFoundException(), false, false]);
        var error = (Control)Value(tab, "InitializationError")!;
        if (!error.Visible || error.Controls.OfType<Button>().Any() ||
            !error.Controls.OfType<Label>().Single().Text.Contains("WebView2 Runtime", StringComparison.Ordinal))
            throw new InvalidOperationException("The missing runtime was treated as a single-tab failure.");
        Console.WriteLine("[ok] A missing-runtime exception offers repair guidance instead of a tab retry");
    }

    private static int RunProfileFailureProbe(Assembly assembly, string profile, string page)
    {
        // Use a regular file where WebView2 needs a directory, then repair the profile.
        var blocked = Path.Combine(profile, "WebView2");
        File.WriteAllText(blocked, "blocked");
        return RunNavigationProbe(assembly, "about:blank", async form =>
        {
            var type = form.GetType();
            var tab = type.GetField("activeTab", PrivateInstance)!.GetValue(form)!;
            var status = (Control)type.GetField("statusOverlay", PrivateInstance)!.GetValue(form)!;
            var start = (Control)type.GetField("startPage", PrivateInstance)!.GetValue(form)!;
            await WaitForAsync(() => Value(tab, "InitializationError") is not null,
                "The invalid profile did not fail initialization.");
            if (!start.Visible || !status.Visible || !status.Text.Contains("WebView2", StringComparison.Ordinal))
                throw new InvalidOperationException("The start page silently hid the shared WebView2 failure.");
            var error = (Control)Value(tab, "InitializationError")!;
            if (error.Controls.OfType<Button>().Any() || error.Controls.OfType<Label>().Single().Text != status.Text)
                throw new InvalidOperationException("A broken profile offered a per-tab retry.");
            File.Delete(blocked);
            await NavigateAfterFailureAsync(form, tab, page);
            if (status.Visible && status.Text.Contains("WebView2", StringComparison.Ordinal))
                throw new InvalidOperationException("The engine warning survived recovery.");
            Console.WriteLine("[ok] A blocked browser profile is reported on the start page and recovers after repair");
        });
    }

    private static void VerifyFailureAppearance(Form form, object failed, object background, Control panel)
    {
        if ((string?)Value(failed, "DisplayTitle") != "initial.html" ||
            (string?)Value(background, "DisplayTitle") != "Saved title")
            throw new InvalidOperationException("Failed tabs lost their file name or saved title.");
        var type = form.GetType();
        var themeType = type.Assembly.GetType("Actrium.Windows.BrowserTheme")!;
        foreach (var name in new[] { "Dark", "Light" })
        {
            var theme = themeType.GetProperty(name)!.GetValue(null)!;
            type.GetMethod("ApplyTheme", PrivateInstance)!.Invoke(form, [theme]);
            var retry = panel.Controls.OfType<Button>().Single();
            if (!panel.BackColor.Equals(Value(theme, "PageBackground")) ||
                !((Control)Value(background, "InitializationError")!).BackColor.Equals(panel.BackColor) ||
                !panel.Controls.OfType<Label>().Single().ForeColor.Equals(Value(theme, "BarForeground")) ||
                !retry.BackColor.Equals(Value(theme, "InputBackground")) ||
                !retry.ForeColor.Equals(Value(theme, "InputForeground")))
                throw new InvalidOperationException($"The failed tab did not follow the {name} theme.");
        }
    }

    private static async Task VerifyStartPageFailureAsync(Form form, CoreWebView2Environment other, string page)
    {
        var type = form.GetType();
        var tab = type.GetMethod("AddTab", PrivateInstance)!.Invoke(form, [null, null])!;
        await ((WebView2)Value(tab, "WebView")!).EnsureCoreWebView2Async(other);
        var initial = Array.CreateInstance(tab.GetType(), 1);
        initial.SetValue(tab, 0);
        await (Task)type.GetMethod("OpenInitialTabsAsync", PrivateInstance)!.Invoke(form, [initial, 0, false])!;
        var start = (Control)type.GetField("startPage", PrivateInstance)!.GetValue(form)!;
        if (!start.Visible || Value(tab, "InitializationError") is not Control { Visible: false })
            throw new InvalidOperationException("A failed start-page controller covered the native start page.");
        if (ReloadButton(form).Enabled)
            throw new InvalidOperationException("A blank start page enabled reload after initialization failed.");
        await NavigateAfterFailureAsync(form, tab, page);
        Console.WriteLine("[ok] A failed start-page controller can navigate without an extra retry");
    }

    private static async Task NavigateAfterFailureAsync(Form form, object tab, string page)
    {
        var error = (Control)Value(tab, "InitializationError")!;
        form.GetType().GetMethod("TryNavigateTabAddress", PrivateInstance)!.Invoke(form, [tab, page, null]);
        await WaitForAsync(() => ((WebView2)Value(tab, "WebView")!).Source?.AbsoluteUri == page &&
            Value(tab, "HostMessageBridge") is not null && error.IsDisposed, "Navigation did not recover the tab.");
    }

    private static async Task VerifyBridgeFailureAsync(Form form, string page)
    {
        var type = form.GetType();
        var tab = type.GetMethod("AddTab", PrivateInstance)!.Invoke(form, ["https://example.org/private?q=secret", null])!;
        var view = (WebView2)Value(tab, "WebView")!;
        var environment = (CoreWebView2Environment)type.GetField("webViewEnvironment", PrivateInstance)!.GetValue(form)!;
        await view.EnsureCoreWebView2Async(environment);
        var actions = type.GetMethod("CreateHostBridgeActions", PrivateInstance)!.Invoke(form, null);
        var bridgeType = type.Assembly.GetType("Actrium.Windows.HostMessageBridge")!;
        var bridge = Activator.CreateInstance(bridgeType, [Value(tab, "Id"), view.CoreWebView2, actions, null])!;
        // The controller goes away after the bridge is created but before script registration.
        view.Dispose();
        await (Task)type.GetMethod("AttachTabBridgeAsync", PrivateInstance)!.Invoke(form, [tab, bridge, false])!;
        if (Value(tab, "HostMessageBridge") is not null || Value(tab, "InitializationError") is not Control error ||
            !error.Controls.OfType<Button>().Any() || (string?)Value(tab, "DisplayTitle") != "example.org")
            throw new InvalidOperationException("A failed bridge was published or the host title was lost.");
        await NavigateAfterFailureAsync(form, tab, page);
        Console.WriteLine("[ok] A closed controller cannot publish a half-attached bridge");
    }
}
