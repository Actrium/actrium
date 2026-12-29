extern alias host;
using host::Actrium.Windows;

internal static partial class Program
{
    private static async Task VerifyLifecycleAsync(Form form)
    {
        var active = form.GetType().GetField("activeTab", PrivateInstance)!;
        await WaitForAsync(() => active.GetValue(form) is BrowserTab { HostMessageBridge: not null,
            WebNavigationId: not null, IsLoading: false }, "The initial page did not finish loading.");
        var tab = (BrowserTab)active.GetValue(form)!;
        VerifyTabIcons();
        await VerifyTabBadgeAsync(form, tab);
        VerifyWebFailure(form, tab);
        await VerifyNewNavigationAsync(form, tab, "actr://test/new");
        await VerifyNewNavigationAsync(form, tab, "actr://test/old");
        await VerifyNewNavigationAsync(form, tab, null);
        await VerifyStartupAsync(cancel: false);
        await VerifyStartupAsync(cancel: true);
        Console.WriteLine("[ok] ACTR navigation, hidden WebView failures and presentation startup");
    }

    private static ActrTabSession CreateSession(IActrTabPresentation presentation) =>
        new(presentation, new VerifiedActrLaunch("test/app@1.0.0", "Guest", "guest.js", "test",
            "signer", "digest", "", "", [], null, "", null, "key"), "actr://test/old");

    private static void VerifyWebFailure(Form form, BrowserTab tab)
    {
        var handler = form.GetType().GetMethod("HandleProcessFailed", PrivateInstance)!;
        using var session = CreateSession(new TestPresentation());
        tab.ActrContent = session;
        tab.IsLoading = true;
        handler.Invoke(form, [tab, "RenderProcessExited"]);
        if (!tab.IsLoading)
            throw new InvalidOperationException("The hidden WebView changed ACTR loading state.");

        tab.ActrContent = null;
        using var navigation = new CancellationTokenSource();
        tab.RealmNavigation = navigation;
        handler.Invoke(form, [tab, "RenderProcessExited"]);
        if (!tab.IsLoading || navigation.IsCancellationRequested)
            throw new InvalidOperationException("The old WebView interfered with a pending local package.");
        tab.CancelRealmNavigation();
        tab.IsLoading = false;
    }

    private static async Task VerifyNewNavigationAsync(Form form, BrowserTab tab, string? target)
    {
        using var session = CreateSession(new TestPresentation());
        tab.Address = session.Address;
        tab.ActrContent = session;
        tab.ActrOpenError = null;
        tab.RetriedActrRenderer = false;
        var stopped = new TaskCompletionSource<ActrRendererFailure>(TaskCreationOptions.RunContinuationsAsynchronously);
        typeof(ActrTabSession).GetProperty(nameof(session.RendererStopped))!.SetValue(session, stopped.Task);
        var watch = (Task)form.GetType().GetMethod("WatchActrRendererAsync", PrivateInstance)!
            .Invoke(form, [tab, session, stopped.Task])!;
        using var navigation = new CancellationTokenSource();
        tab.RealmNavigation = navigation;
        tab.PendingRealmInput = target is null ? null : new PendingRealmInput(target, recordVisit: true);
        stopped.SetResult(new ActrRendererFailure(ActrOpenFailure.GuestCrashed, "stopped", true));
        await Task.Yield();
        if (tab.RealmNavigation != navigation || tab.PendingRealmAddress != target ||
            tab.ActrOpenError is not null || tab.RetriedActrRenderer)
            throw new InvalidOperationException($"Old recovery took over the pending {target ?? "local"} navigation.");

        if (target is null)
            tab.CancelRealmNavigation();
        else
        {
            if (target == session.Address)
                form.GetType().GetMethod("ShowActrOpenFailure", PrivateInstance)!
                    .Invoke(form, [tab, target, ActrOpenFailure.DownloadFailed, null, null]);
            else
            {
                tab.ActrContent = null;
                tab.Address = target;
            }
            tab.PendingRealmInput = null;
            tab.RealmNavigation = null;
        }
        await watch.WaitAsync(TimeSpan.FromSeconds(3));
        string? expected = target is null ? ActrOpenFailure.GuestCrashed
            : target == session.Address ? ActrOpenFailure.DownloadFailed : null;
        if (tab.RetriedActrRenderer || tab.ActrContent == session ||
            tab.ActrOpenError != expected || tab.Address != (target ?? session.Address))
            throw new InvalidOperationException("Stale recovery overwrote a replacement or left a dead view.");
    }

    private static async Task VerifyStartupAsync(bool cancel)
    {
        Environment.SetEnvironmentVariable("ACTRIUM_LIFECYCLE_TEST_CHILD", "1");
        Environment.SetEnvironmentVariable("ACTRIUM_WINDOWS_RNW_HELPER", Environment.ProcessPath);
        var presentation = new TestPresentation();
        using var session = CreateSession(presentation);
        using var cancellation = new CancellationTokenSource(TimeSpan.FromSeconds(8));
        var start = session.StartAsync(Guid.NewGuid(), 1, "test", cancellation.Token);
        await presentation.Active.Task.WaitAsync(cancellation.Token);
        if (cancel)
            cancellation.Cancel();
        presentation.Failure.SetResult("show failed");
        try
        {
            await start.WaitAsync(TimeSpan.FromSeconds(2));
            throw new InvalidOperationException("The failed presentation was accepted.");
        }
        catch (OperationCanceledException) when (cancel && cancellation.IsCancellationRequested) { }
        catch (ActrOpenException error) when (!cancel && error.Code == ActrOpenFailure.GuestStartFailed &&
            error.Message == "show failed") { }
        finally
        {
            session.Dispose();
            await presentation.Closed.Task.WaitAsync(TimeSpan.FromSeconds(5));
        }
    }

    private sealed class TestPresentation : IActrTabPresentation
    {
        public Control Content { get; } = new Panel();
        public TaskCompletionSource Closed { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public TaskCompletionSource Active { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public TaskCompletionSource<string> Failure { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public Task<string> Failed => Failure.Task;
        public Task AttachAsync(ActrRendererView view, CancellationToken cancellation) => Task.CompletedTask;
        public void SetActive(bool active) { if (active) Active.TrySetResult(); }
        public void RequestFocus() => throw new NotSupportedException();
        public Task<Bitmap> CaptureSnapshotAsync() => throw new NotSupportedException();
        public void Dispose()
        {
            Content.Dispose();
            Closed.TrySetResult();
        }
    }

    // Acknowledge open without publishing a first frame. The presentation supplies the failure.
    private static async Task<int> ServeRendererAsync()
    {
        using var input = Console.OpenStandardInput();
        using var output = Console.OpenStandardOutput();
        while (await ActrRendererProtocol.ReadAsync(input) is { } message)
        {
            using var frame = message;
            var id = frame.RootElement.GetProperty("id");
            await ActrRendererProtocol.WriteAsync(output, new { type = "reply", id, result = true });
            if (frame.RootElement.GetProperty("type").GetString() == "close")
                break;
        }
        return 0;
    }
}
