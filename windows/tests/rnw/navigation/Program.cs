using System.Collections;
using System.Reflection;
using System.Text.Json;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

internal static partial class Program
{
    private const BindingFlags PrivateInstance = BindingFlags.Instance | BindingFlags.NonPublic;

    [STAThread]
    private static int Main(string[] args)
    {
        if (Environment.GetEnvironmentVariable("ACTRIUM_LIFECYCLE_TEST_CHILD") == "1")
            return ServeRendererAsync().GetAwaiter().GetResult();
        var privateClose = args is ["--private-close"];
        var libraryPages = args is ["--library-pages", _, _];
        var webFocus = args is ["--web-focus", _];
        var lifecycle = args is ["--tab-lifecycle"];
        var webTabsOnly = lifecycle || args is ["--web-tabs"];
        if (!privateClose && !webFocus && !webTabsOnly && args.Length != 3)
            throw new ArgumentException("Expected a trusted profile, a signed Guest and the portable Helper path.");
        var assembly = Assembly.Load("Actrium");
        var pathsType = assembly.GetType("Actrium.Windows.WindowsAppPaths", throwOnError: true)!;
        var profileVariable = (string)pathsType.GetField("UserDataRootEnvironmentVariable")!.GetRawConstantValue()!;
        if (privateClose)
            return PrivateWindowStorageProbe.Run(assembly, profileVariable);
        if (webFocus)
            return RunWebFocusProbe(assembly, profileVariable, args[1]);
        if (libraryPages)
            return RunLibraryPagesProbe(assembly, profileVariable, args[1], args[2]);

        var profile = webTabsOnly ? Directory.CreateTempSubdirectory("actrium-web-tabs-").FullName : args[0];
        Environment.SetEnvironmentVariable(profileVariable, profile);
        if (!webTabsOnly)
            Environment.SetEnvironmentVariable("ACTRIUM_WINDOWS_RNW_HELPER", args[2]);
        ApplicationConfiguration.Initialize();
        VerifyAddressIcons();

        var firstPage = WritePage(profile, "initial.html");
        if (lifecycle)
            return RunNavigationProbe(assembly, firstPage, VerifyLifecycleAsync);
        var nextPage = WritePage(profile, "next.html");
        if (webTabsOnly && RunProfileFailureProbe(assembly, profile, firstPage) != 0)
            return 1;
        return RunNavigationProbe(assembly, firstPage, async form =>
        {
            await VerifyWebTabSwitchAsync(form, firstPage, nextPage);
            if (webTabsOnly)
            {
                await VerifyPendingReloadAsync(form);
                await VerifyInitializationFailureAsync(form, firstPage, nextPage);
                return;
            }
            await SelectedFileCapabilityProbe.RunAsync(form, profile);
            await VerifyNavigationAsync(form, new Uri(args[1]).AbsoluteUri, firstPage, nextPage);
            Console.WriteLine("[ok] Guest keeps the same active tab and address while the old WebView attempts navigation or opens a popup");
        }, nextPage);
    }

    private static int RunNavigationProbe(Assembly assembly, string firstPage, Func<Form, Task> verify, string? secondPage = null)
    {
        var optionsType = assembly.GetType("Actrium.Windows.WindowsStartupOptions", throwOnError: true)!;
        string[] urls = secondPage is null ? ["--url", firstPage] : ["--url", firstPage, "--url", secondPage];
        var options = optionsType.GetMethod("FromArgs")!.Invoke(null, [urls]);
        var formType = assembly.GetType("Actrium.Windows.MainForm", throwOnError: true)!;
        using var form = (Form)Activator.CreateInstance(formType, options)!;
        var result = 1;
        form.Shown += async (_, _) =>
        {
            try
            {
                await verify(form);
                result = 0;
            }
            catch (Exception error)
            {
                Console.Error.WriteLine(error);
            }
            finally
            {
                form.Close();
            }
        };
        Application.Run(form);
        return result;
    }

    private static async Task VerifyWebTabSwitchAsync(Form form, string firstPage, string nextPage)
    {
        var type = form.GetType();
        var tabs = (IList)type.GetField("tabs", PrivateInstance)!.GetValue(form)!;
        WebView2 View(int index) => (WebView2)Value(tabs[index], "WebView")!;
        await WaitForAsync(() => tabs.Count == 2 && View(0).Visible && !View(1).Visible
            && View(0).Source?.AbsoluteUri == firstPage && View(1).Source?.AbsoluteUri == nextPage,
            "The two web tabs did not finish opening.");

        var activate = type.GetMethod("ActivateTab", PrivateInstance)!;
        foreach (var index in new[] { 1, 0 })
        {
            var outgoing = View(1 - index);
            var incoming = View(index);
            var covered = false;
            void OnVisibilityChanged(object? sender, EventArgs args) =>
                covered = !outgoing.Visible && incoming.Visible && incoming.Parent!.Controls.GetChildIndex(incoming) == 0;

            outgoing.VisibleChanged += OnVisibilityChanged;
            try
            {
                activate.Invoke(form, [Value(tabs[index], "Id")]);
            }
            finally
            {
                outgoing.VisibleChanged -= OnVisibilityChanged;
            }
            if (!covered || outgoing.Visible || !incoming.Visible)
                throw new InvalidOperationException("The incoming WebView must cover the host before the old view hides.");
        }
        await (Task)type.GetMethod("CloseTabAsync", PrivateInstance)!.Invoke(form, [Value(tabs[1], "Id")])!;
        Console.WriteLine("[ok] Web tab switches keep the host covered in both directions");
    }

    private static Button ReloadButton(Form form)
    {
        var toolbar = form.GetType().GetField("toolbar", PrivateInstance)!.GetValue(form)!;
        return (Button)toolbar.GetType().GetField("reloadButton", PrivateInstance)!.GetValue(toolbar)!;
    }

    private static async Task VerifyPendingReloadAsync(Form form)
    {
        const string target = "https://reload.invalid/slow";
        var tab = form.GetType().GetField("activeTab", PrivateInstance)!.GetValue(form)!;
        var core = ((WebView2)Value(tab, "WebView")!).CoreWebView2;
        var requests = 0;
        CoreWebView2Deferral? held = null;
        void Serve(object? sender, CoreWebView2WebResourceRequestedEventArgs args)
        {
            if (args.Request.Uri != target)
                return;
            args.Response = core.Environment.CreateWebResourceResponse(
                new MemoryStream("<title>Reload</title>"u8.ToArray()), 200, "OK", "Content-Type: text/html\r\nCache-Control: no-store");
            if (++requests == 1)
                held = args.GetDeferral();
        }

        core.WebResourceRequested += Serve;
        try
        {
            core.Navigate(target);
            await WaitForAsync(() => held is not null, "The first request did not start.");
            var button = ReloadButton(form);
            if (!button.Enabled || core.Source == target)
                throw new InvalidOperationException("Expected an enabled reload button before the new document committed.");
            typeof(Button).GetMethod("OnClick", PrivateInstance)!.Invoke(button, [EventArgs.Empty]);
            await WaitForAsync(() => requests == 2 && core.Source == target && Value(tab, "IsLoading") is false,
                "Reload did not restart the pending request.");
            Console.WriteLine("[ok] Reload restarts the pending request without revisiting the outgoing page");
        }
        finally
        {
            core.WebResourceRequested -= Serve;
            held?.Complete();
        }
    }

    private static async Task VerifyNavigationAsync(Form form, string guest, string firstPage, string nextPage)
    {
        var formType = form.GetType();
        var activeTab = formType.GetField("activeTab", PrivateInstance)!;
        var toolbar = formType.GetField("toolbar", PrivateInstance)!.GetValue(form)!;
        var addressBox = (TextBox)toolbar.GetType().GetField("addressBox", PrivateInstance)!.GetValue(toolbar)!;
        var submitAddress = toolbar.GetType().GetMethod("SubmitAddress", PrivateInstance)!;
        void Navigate(string address)
        {
            addressBox.Text = address;
            submitAddress.Invoke(toolbar, null);
        }

        WebView2? webView = null;
        await WaitForAsync(() =>
        {
            webView = Value(activeTab.GetValue(form), "WebView") as WebView2;
            return webView?.Source?.AbsoluteUri == firstPage;
        }, "The initial web page did not open.");
        var tab = activeTab.GetValue(form)!;
        var browser = webView!.CoreWebView2;
        var find = (Control)formType.GetField("findBar", PrivateInstance)!.GetValue(form)!;
        formType.GetMethod("OpenFindBar", PrivateInstance)!.Invoke(form, null);
        if (!find.Visible)
            throw new InvalidOperationException("Find did not open on the initial web page.");
        toolbar.GetType().GetMethod("FocusAddress")!.Invoke(toolbar, null);
        Navigate(guest);
        await WaitForAsync(() => Value(tab, "ActrContent") is not null || Value(tab, "ActrOpenError") is not null,
            "The signed Guest did not take over the tab.");
        if (Value(tab, "ActrOpenError") is string guestError)
            throw new InvalidOperationException($"The signed Guest failed to open: {guestError}.");
        if (find.Visible)
            throw new InvalidOperationException("Find remained attached to the hidden WebView after Guest activation.");

        await VerifyThumbnailAsync(tab);
        await VerifyBlockedPopupAsync(form, browser, nextPage);

        var intercepted = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        void CaptureNavigation(object? sender, CoreWebView2NavigationStartingEventArgs args)
        {
            if (args.Uri == nextPage)
                intercepted.TrySetResult(args.Cancel);
        }
        browser.NavigationStarting += CaptureNavigation;
        try
        {
            browser.Navigate(nextPage);
            if (!await intercepted.Task.WaitAsync(TimeSpan.FromSeconds(10)))
                throw new InvalidOperationException("The old WebView was allowed to navigate while the Guest was active.");
        }
        finally
        {
            browser.NavigationStarting -= CaptureNavigation;
        }
        if (!ReferenceEquals(tab, activeTab.GetValue(form)) || (string?)Value(tab, "Address") != guest || addressBox.Text != guest)
            throw new InvalidOperationException("The Guest tab lost its address.");
        VerifySavedGuestAddress(form, guest);

        var guestSnapshot = Value(tab, "Snapshot");
        Navigate(nextPage);
        if (ReferenceEquals(guestSnapshot, Value(tab, "Snapshot")))
            throw new InvalidOperationException("The web page inherited the previous Guest thumbnail.");
        await WaitForAsync(() => Value(tab, "ActrContent") is null && browser.Source == nextPage,
            "Explicit navigation did not switch the same tab back to web content.");
    }

    private static async Task VerifyBlockedPopupAsync(Form form, CoreWebView2 browser, string address)
    {
        var tabs = (ICollection)form.GetType().GetField("tabs", PrivateInstance)!.GetValue(form)!;
        var initialCount = tabs.Count;
        var intercepted = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        void CapturePopup(object? sender, CoreWebView2NewWindowRequestedEventArgs args)
        {
            if (args.Uri == address)
                intercepted.TrySetResult(args.Handled);
        }

        browser.NewWindowRequested += CapturePopup;
        try
        {
            await browser.ExecuteScriptAsync($"void window.open({JsonSerializer.Serialize(address)}, '_blank')")
                .WaitAsync(TimeSpan.FromSeconds(10));
            if (!await intercepted.Task.WaitAsync(TimeSpan.FromSeconds(10)) || tabs.Count != initialCount)
                throw new InvalidOperationException("The old WebView was allowed to open a tab while the Guest was active.");
        }
        finally
        {
            browser.NewWindowRequested -= CapturePopup;
        }
    }

    private static void VerifySavedGuestAddress(Form form, string guest)
    {
        var formType = form.GetType();
        formType.GetMethod("PersistSession", PrivateInstance)!.Invoke(form, null);
        var sessionStore = formType.GetField("sessionStore", PrivateInstance)!.GetValue(form)!;
        var snapshot = sessionStore.GetType().GetMethod("Load")!.Invoke(sessionStore, null);
        var savedTabs = ((IEnumerable)Value(snapshot, "Tabs")!).Cast<object>();
        if ((string?)Value(savedTabs.Single(), "Address") != guest)
            throw new InvalidOperationException("The browser session did not save the Guest address.");
    }

    private static object? Value(object? owner, string name) => owner?.GetType().GetProperty(name)!.GetValue(owner);

    private static string WritePage(string profile, string fileName)
    {
        var path = Path.Combine(profile, fileName);
        File.WriteAllText(path, $"<!doctype html><title>{fileName}</title>");
        return new Uri(path).AbsoluteUri;
    }

    private static async Task VerifyThumbnailAsync(object tab, Image? previous = null)
    {
        await WaitForAsync(() => Value(tab, "Snapshot") is Bitmap image
            && !ReferenceEquals(image, previous), "RNW did not refresh the tab thumbnail.");
        var bitmap = (Bitmap)Value(tab, "Snapshot")!;
        if (Math.Max(bitmap.Width, bitmap.Height) > 512)
            throw new InvalidOperationException("The cached thumbnail exceeded 512 pixels.");
        var background = bitmap.GetPixel(0, 0);
        for (var y = 0; y < bitmap.Height; y += 2)
            for (var x = 0; x < bitmap.Width; x += 2)
                if (bitmap.GetPixel(x, y) != background)
                    return;
        throw new InvalidOperationException("RNW returned a blank thumbnail.");
    }

    private static async Task WaitForAsync(Func<bool> ready, string error)
    {
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(40));
        try
        {
            while (!ready())
                await Task.Delay(100, deadline.Token);
        }
        catch (OperationCanceledException) when (deadline.IsCancellationRequested)
        {
            throw new TimeoutException(error);
        }
    }
}
