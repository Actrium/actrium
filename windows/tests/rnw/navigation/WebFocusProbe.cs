using System.Net;
using System.Net.Sockets;
using System.Reflection;
using System.Text;
using Microsoft.Web.WebView2.WinForms;

internal static partial class Program
{
    private static int RunWebFocusProbe(Assembly assembly, string profileVariable, string profile)
    {
        Directory.CreateDirectory(profile);
        Environment.SetEnvironmentVariable(profileVariable, profile);
        ApplicationConfiguration.Initialize();
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var origin = $"http://127.0.0.1:{((IPEndPoint)listener.LocalEndpoint).Port}/";
        return RunNavigationProbe(assembly, origin, async form =>
        {
            using var stop = new CancellationTokenSource();
            var server = ServePagesAsync(listener, stop.Token);
            try
            {
                await new WebFocusProbe(form, origin).VerifyAsync();
            }
            finally
            {
                stop.Cancel();
                await server;
            }
            Console.WriteLine("[ok] Web popups, redirects, address editing and tab focus");
        });
    }

    private static async Task ServePagesAsync(TcpListener listener, CancellationToken stop)
    {
        try
        {
            while (!stop.IsCancellationRequested)
            {
                using var client = await listener.AcceptTcpClientAsync(stop);
                using var stream = client.GetStream();
                using var reader = new StreamReader(stream);
                var request = await reader.ReadLineAsync(stop);
                if (request is null)
                    continue;
                while (!string.IsNullOrEmpty(await reader.ReadLineAsync(stop))) { }
                var status = request.StartsWith("GET /jump ", StringComparison.Ordinal)
                    ? "302 Found\r\nLocation: /final" : "200 OK";
                const string html = "<title>ready</title><link rel='icon' href='data:,'><a id='link' target='_blank' href='/link'>Open</a>";
                var headers = $"HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {html.Length}\r\nConnection: close\r\n\r\n";
                await stream.WriteAsync(Encoding.ASCII.GetBytes(headers + html), stop);
            }
        }
        catch (OperationCanceledException) when (stop.IsCancellationRequested)
        {
            // The probe finished while the server was waiting for another request.
        }
    }

    private sealed class WebFocusProbe(Form form, string origin)
    {
        private static object Field(object owner, string name) =>
            owner.GetType().GetField(name, PrivateInstance)!.GetValue(owner)!;

        private object Tab => Field(form, "activeTab");
        private WebView2 Web => (WebView2)Value(Tab, "WebView")!;
        private TextBox Address => (TextBox)Field(Field(form, "toolbar"), "addressBox");

        private void Shortcut(Keys keys)
        {
            if (form.GetType().GetMethod("TryHandleAppShortcut", PrivateInstance)!.Invoke(form, [keys]) is not true)
                throw new InvalidOperationException($"The browser did not handle {keys}.");
        }

        private void TypeAddress(string text)
        {
            const int WmChar = 0x0102;
            if (!Address.Focused)
                throw new InvalidOperationException("The address field did not receive focus before typing.");
            foreach (var character in text)
                SendMessage(Address.Handle, WmChar, character, 1);
            if (Address.Text != text)
                throw new InvalidOperationException($"Expected to type '{text}', got '{Address.Text}'.");
        }

        public async Task VerifyAsync()
        {
            await WaitForAsync(() => Tab is not null && Web.CoreWebView2?.DocumentTitle == "ready"
                && Value(Tab, "IsLoading") is false, "The loopback page did not open.");
            Web.Focus();
            await WaitForAsync(() => Web.ContainsFocus, "The opener did not receive keyboard focus.");
            await VerifyPopupAsync("document.getElementById('link').click()", "link");
            VerifyTabFocusHandoff();
            await VerifyPopupAsync("void window.open('/popup', '_blank')", "popup");
            await VerifyPopupAsync("void window.open('/jump', '_blank')", "final");
            await VerifyAddressAsync();
            await VerifyTabChangesAsync();
            await VerifyEarlySubmitAsync();
            VerifyFindReturn();
            await VerifyWindowSwitchAsync();
            await VerifyBackgroundPopupAsync();
            await VerifyCancelledRealmAsync();
            VerifyFullScreenAddress();
        }

        private void VerifyFullScreenAddress()
        {
            Web.Focus();
            Shortcut(Keys.F11);
            Shortcut(Keys.Control | Keys.L);
            TypeAddress("during-fullscreen");
            Shortcut(Keys.F11);
            if (!Address.Focused || Address.Text != "during-fullscreen")
                throw new InvalidOperationException("Leaving full screen discarded a newer address edit.");
            Shortcut(Keys.F11);
            Shortcut(Keys.Control | Keys.F);
            Shortcut(Keys.F11);
            if (!((Control)Field(form, "findBar")).ContainsFocus)
                throw new InvalidOperationException("Leaving full screen closed a newly opened Find field.");
            Shortcut(Keys.Escape);
            Shortcut(Keys.F11);
            Shortcut(Keys.Control | Keys.L);
            if (!Address.Focused || !Address.Visible)
                throw new InvalidOperationException("Ctrl+L did not reveal the address field in full screen.");
            if (Field(form, "isFullScreen") is false)
                Shortcut(Keys.F11);
            Shortcut(Keys.Control | Keys.T);
            if (!Address.Focused || !Address.Visible || Address.Text.Length != 0)
                throw new InvalidOperationException("A new full-screen tab did not accept address input.");
        }

        private async Task VerifyBackgroundPopupAsync()
        {
            var opener = Web;
            Shortcut(Keys.Control | Keys.T);
            var selected = Tab;
            TypeAddress("keep this");
            var tabs = (System.Collections.ICollection)Field(form, "tabs");
            var count = tabs.Count;
            await opener.ExecuteScriptAsync("void window.open('/late-popup', '_blank')");
            await WaitForAsync(() => tabs.Count > count, "The background popup was not opened.");
            if (Tab != selected || !Address.Focused || Address.Text != "keep this")
                throw new InvalidOperationException("A background page stole the active tab and its draft.");
        }

        private async Task VerifyCancelledRealmAsync()
        {
            Shortcut(Keys.Control | Keys.T);
            TypeAddress("ri_cancelled");
            SendMessage(Address.Handle, 0x0100, (int)Keys.Enter, 1);
            SendMessage(Address.Handle, 0x0101, (int)Keys.Enter, 1);
            if (Value(Tab, "PendingRealmAddress") is null)
                throw new InvalidOperationException("The early Realm navigation was not queued.");
            Shortcut(Keys.Escape);
            await WaitForAsync(() => Value(Tab, "HostMessageBridge") is not null, "WebView did not initialize.");
            if (Value(Tab, "IsShowingStartPage") is not true || Value(Tab, "IsShowingErrorPage") is true
                || Value(Tab, "IsNavigating") is true || Address.Text != "")
                throw new InvalidOperationException("A cancelled Realm request resumed after WebView initialization.");
        }

        private async Task VerifyPopupAsync(string script, string path)
        {
            var opener = Tab;
            var expected = origin + path;
            await Web.ExecuteScriptAsync(script);
            await WaitForAsync(() => Tab != opener && Web.CoreWebView2?.DocumentTitle == "ready"
                && Web.Source?.AbsoluteUri == expected && Value(Tab, "IsLoading") is false,
                $"The new tab did not finish loading {expected}.");
            if ((string?)Value(Tab, "Address") != expected || Address.Text != expected || !Web.ContainsFocus)
                throw new InvalidOperationException($"Expected a focused page at {expected}, got model '{Value(Tab, "Address")}', " +
                    $"address '{Address.Text}', address focus {Address.Focused}, page focus {Web.ContainsFocus}.");
        }

        private async Task ChangePathAsync(string path)
        {
            await Web.ExecuteScriptAsync($"history.pushState(null, '', '/{path}')");
            await WaitForAsync(() => (string?)Value(Tab, "Address") == origin + path,
                $"The browser did not observe the same-document navigation to {path}.");
        }

        private async Task VerifyAddressAsync()
        {
            Shortcut(Keys.Control | Keys.L);
            await ChangePathAsync("selection");
            if (!Address.Focused || Address.Text != origin + "selection" || Address.SelectedText != Address.Text)
                throw new InvalidOperationException("Selection alone blocked a URL update or lost the Ctrl+L selection.");

            // Simulate composition boundaries without requiring a specific installed IME.
            const int WmImeStartComposition = 0x010D, WmImeEndComposition = 0x010E;
            SendMessage(Address.Handle, WmImeStartComposition, 0, 0);
            await ChangePathAsync("composing");
            if (Address.Text != origin + "selection")
                throw new InvalidOperationException("Navigation interrupted an address composition.");
            SendMessage(Address.Handle, WmImeEndComposition, 0, 0);
            if (Address.Text != origin + "composing")
                throw new InvalidOperationException("A cancelled composition left a stale URL.");

            Shortcut(Keys.Control | Keys.L);
            TypeAddress("x");
            await ChangePathAsync("editing");
            if (!Address.Focused || Address.Text != "x")
                throw new InvalidOperationException("A navigation replaced an address edit.");
            await VerifyBackgroundTabAsync();
            VerifyBackgroundDrag();
            VerifyOverviewReturn();
            Shortcut(Keys.Escape);
            if (Address.Text != origin + "editing")
                throw new InvalidOperationException("Escape did not restore the latest address.");
        }

        private void VerifyBackgroundDrag()
        {
            var active = Tab;
            var strip = (Control)Value(Field(form, "toolbar"), "TabStrip")!;
            var first = (Rectangle)strip.GetType().GetMethod("VisibleSlot", PrivateInstance)!.Invoke(strip, [0])!;
            var center = first.Left + first.Width / 2;
            void Mouse(string name, int x) => strip.GetType().GetMethod(name, PrivateInstance)!.Invoke(strip,
                [new MouseEventArgs(MouseButtons.Left, 1, x, first.Top + first.Height / 2, 0)]);
            Mouse("OnMouseDown", center);
            Mouse("OnMouseMove", center + SystemInformation.DragSize.Width);
            var dragging = Field(strip, "dragging") is true;
            Mouse("OnMouseUp", center);
            if (!dragging || Tab != active || !Address.Focused || Address.Text != "x")
                throw new InvalidOperationException("Dragging a background tab changed the active tab or address edit.");
        }

        private void VerifyOverviewReturn()
        {
            // A mouse press transfers focus to the toolbar button before Click.
            var button = (Button)Field(Field(form, "toolbar"), "overviewButton");
            if (!button.Focus())
                throw new InvalidOperationException("The overview button did not take focus.");
            button.PerformClick();
            if (!((Control)Field(form, "overviewPanel")).ContainsFocus)
                throw new InvalidOperationException("The overview did not receive keyboard input.");
            Shortcut(Keys.Escape);
            if (!Address.Focused || Address.Text != "x" || Address.SelectionStart != 1 || Address.SelectionLength != 0)
                throw new InvalidOperationException("Dismissing the overview lost the address edit or caret.");
        }

        private async Task VerifyBackgroundTabAsync()
        {
            var active = Tab;
            var page = Web;
            var changed = false;
            void OnChange(object? sender, EventArgs args) => changed = true;
            Address.LostFocus += OnChange;
            Address.TextChanged += OnChange;
            try
            {
                await page.ExecuteScriptAsync("""
                    void window.actriumHost.openTab({ activate: false })
                        .then(({tabId}) => window.actriumHost.closeTab(tabId))
                        .then(closed => document.title = closed ? 'closed' : 'failed')
                        .catch(error => document.title = error.message)
                    """);
                await WaitForAsync(() => page.CoreWebView2.DocumentTitle != "ready", "The background tab did not close.");
                if (page.CoreWebView2.DocumentTitle != "closed")
                    throw new InvalidOperationException($"Background open/close failed: {page.CoreWebView2.DocumentTitle}");
                if (Tab != active || changed || !Address.Focused || Address.Text != "x")
                    throw new InvalidOperationException("A background tab disturbed the current address edit.");
            }
            finally
            {
                Address.LostFocus -= OnChange;
                Address.TextChanged -= OnChange;
            }
        }

        private async Task VerifyTabChangesAsync()
        {
            var last = Tab;
            Shortcut(Keys.Control | Keys.D1);
            if (Tab == last || !Web.ContainsFocus || Address.Text != origin)
                throw new InvalidOperationException("Ctrl+1 did not move focus to the first page.");
            Shortcut(Keys.Control | Keys.Shift | Keys.Tab);
            if (Tab != last || !Web.ContainsFocus || Address.Text != origin + "editing")
                throw new InvalidOperationException("Ctrl+Shift+Tab did not restore the previous page.");

            // Do not yield between shortcuts. Close the first page during initialization,
            // then move focus away from the second before its WebView is ready.
            Shortcut(Keys.Control | Keys.T);
            Shortcut(Keys.Control | Keys.W);
            Shortcut(Keys.Control | Keys.T);
            if (!Address.Focused || Address.Text.Length != 0)
                throw new InvalidOperationException("The new tab was not immediately ready for address input.");
            TypeAddress("draft");
            Address.Select(1, 2);
            Shortcut(Keys.Control | Keys.Shift | Keys.A);
            var overview = (Control)Field(form, "overviewPanel");
            await WaitForAsync(() => Value(Tab, "HostMessageBridge") is { } bridge && Field(bridge, "isAttached") is true,
                "The new tab did not finish WebView initialization.");
            if (!overview.ContainsFocus)
                throw new InvalidOperationException("Late WebView initialization stole focus from the overview.");
            Shortcut(Keys.Escape);
            if (!Address.Focused || Address.Text != "draft" || Address.SelectedText != "ra")
                throw new InvalidOperationException("Dismissing the overview lost the draft or selection entered during initialization.");
            Shortcut(Keys.Control | Keys.W);
            if (Tab != last || !Web.ContainsFocus)
                throw new InvalidOperationException("Closing the new tab did not restore the previous page.");
        }

        private void VerifyTabFocusHandoff()
        {
            var page = Web;
            var start = (Control)Field(form, "startPage");
            // A final-state check misses WinForms selecting the old URL while hiding the page.
            var focusedAddresses = new List<string>();
            void RecordFocus(object? sender, EventArgs args) => focusedAddresses.Add(Address.Text);
            Address.GotFocus += RecordFocus;
            try
            {
                Shortcut(Keys.Control | Keys.T);
                if (!Address.Focused || focusedAddresses is not [""])
                    throw new InvalidOperationException($"New tab focused the address with [{string.Join(", ", focusedAddresses)}].");
                focusedAddresses.Clear();
                Shortcut(Keys.Control | Keys.Shift | Keys.Tab);
                if (!page.ContainsFocus)
                    throw new InvalidOperationException("The original page did not regain focus.");
                Shortcut(Keys.Control | Keys.Tab);
                if (focusedAddresses.Count != 0 || !start.ContainsFocus)
                    throw new InvalidOperationException("Switching to an existing start page routed focus through the address.");
                Shortcut(Keys.Control | Keys.Shift | Keys.A);
                Shortcut(Keys.Control | Keys.Shift | Keys.Tab);
                if (!page.ContainsFocus || focusedAddresses.Count != 0)
                    throw new InvalidOperationException("Leaving overview routed focus through the address.");
                Shortcut(Keys.Control | Keys.F);
                Shortcut(Keys.Escape);
                if (!page.ContainsFocus || focusedAddresses.Count != 0)
                    throw new InvalidOperationException("Closing Find routed focus through the address.");
                // Close the popup, then the blank tab to return to the opener.
                Shortcut(Keys.Control | Keys.W);
                if (!start.ContainsFocus || focusedAddresses.Count != 0)
                    throw new InvalidOperationException("Closing the active page routed focus through the address.");
                Shortcut(Keys.Control | Keys.W);
                if (!Web.ContainsFocus || Address.Text != origin || focusedAddresses.Count != 0)
                    throw new InvalidOperationException("Closing the start page did not return directly to the opener.");
            }
            finally
            {
                Address.GotFocus -= RecordFocus;
            }
        }

        private async Task VerifyEarlySubmitAsync()
        {
            const int WmKeyDown = 0x0100, WmKeyUp = 0x0101;
            var target = origin + "immediate";
            // Enter before the message loop can complete WebView creation.
            Shortcut(Keys.Control | Keys.T);
            TypeAddress(target);
            SendMessage(Address.Handle, WmKeyDown, (int)Keys.Enter, 1);
            SendMessage(Address.Handle, WmKeyUp, (int)Keys.Enter, 1);
            await WaitForAsync(() => Web.CoreWebView2?.DocumentTitle == "ready" && Value(Tab, "IsLoading") is false,
                "The new tab dropped an address submitted during initialization.");
            if (Web.Source?.AbsoluteUri != target || Address.Text != target || !Web.ContainsFocus)
                throw new InvalidOperationException("The initial document superseded the submitted address or stole focus.");
        }

        private void VerifyFindReturn()
        {
            var find = (Control)Field(form, "findBar");
            Shortcut(Keys.Control | Keys.L);
            TypeAddress("first");
            Shortcut(Keys.Control | Keys.F);
            if (!find.ContainsFocus)
                throw new InvalidOperationException("Find did not receive focus.");
            var query = (TextBox)Field(find, "queryBox");
            query.Text = "match";
            query.Select(1, 2);
            var overview = (Button)Field(Field(form, "toolbar"), "overviewButton");
            overview.Focus();
            overview.PerformClick();
            Shortcut(Keys.Escape);
            if (!query.Focused || query.SelectedText != "at")
                throw new InvalidOperationException("Dismissing the overview lost the Find selection.");
            Shortcut(Keys.Escape);
            if (!Address.Focused || Address.Text != "first")
                throw new InvalidOperationException("Closing Find lost the active address draft.");

            Shortcut(Keys.Control | Keys.F);
            Shortcut(Keys.Control | Keys.L);
            TypeAddress("second");
            Shortcut(Keys.Control | Keys.F);
            Shortcut(Keys.Escape);
            if (!Address.Focused || Address.Text != "second")
                throw new InvalidOperationException("Find restored an obsolete address draft.");

            // Refocusing the existing search field directly bypasses the Ctrl+F handler.
            Shortcut(Keys.Control | Keys.F);
            Shortcut(Keys.Control | Keys.L);
            if (!((TextBox)Field(find, "queryBox")).Focus())
                throw new InvalidOperationException("Could not return to the open search field.");
            Shortcut(Keys.Escape);
            if (Address.Text != (string?)Value(Tab, "Address"))
                throw new InvalidOperationException("Closing a refocused search field revived a discarded draft.");
        }

        private async Task VerifyWindowSwitchAsync()
        {
            Shortcut(Keys.Control | Keys.L);
            TypeAddress("unfinished");
            using var other = new Form { Text = "Focus test", ShowInTaskbar = false };
            var input = new TextBox();
            other.Controls.Add(input);
            other.Show();
            other.Activate();
            input.Focus();
            await WaitForAsync(() => input.Focused && !form.ContainsFocus, "The second window did not take focus.");
            form.Activate();
            await WaitForAsync(() => form.ContainsFocus, "The browser did not regain focus.");
            if (!Address.Focused || Address.Text != "unfinished")
                throw new InvalidOperationException("Switching windows discarded the in-progress address edit.");
        }
    }
}
