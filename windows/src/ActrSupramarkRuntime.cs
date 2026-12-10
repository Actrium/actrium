using System.Globalization;
using System.Text.Json;
using Microsoft.Web.WebView2.Core;

namespace Actrium.Windows;

internal sealed record ActrSupramarkRequest(string Operation, string Source, string? Engine, JsonElement? Options);

// Hosts the offline WASM runtime for the renderer's SupraMark adapters.
internal sealed class ActrSupramarkRuntime : IDisposable
{
    private const string Origin = "https://actrium-supramark.invalid";
    private const string Page = Origin + "/index.html";
    private static readonly JsonSerializerOptions RequestJson = new(JsonSerializerDefaults.Web);
    private readonly Form owner = new() { ShowInTaskbar = false };
    private readonly CancellationTokenSource lifetime = new();
    private readonly CancellationToken lifetimeToken;
    private readonly Lane parser = new("Parser");
    private readonly Lane diagrams = new("Diagrams");
    private long nextId;
    private volatile bool disposed;

    public ActrSupramarkRuntime()
    {
        // Create the dispatch window on the app's UI thread before a Helper can call it.
        _ = owner.Handle;
        lifetimeToken = lifetime.Token;
    }

    public async Task<object?> ProcessAsync(JsonElement input, CancellationToken cancellation)
    {
        ObjectDisposedException.ThrowIf(disposed, this);
        var operation = ActrWindowsHost.ReadString(input, "operation", 8);
        var lane = operation switch
        {
            "parse" => parser,
            "render" => diagrams,
            _ => throw new InvalidDataException("Unknown SupraMark runtime operation."),
        };
        var source = ActrWindowsHost.ReadString(input, "source", 64 * 1024, allowEmpty: true);
        var engine = operation == "render" ? ActrWindowsHost.ReadString(input, "engine", 32) : null;
        var options = input.TryGetProperty("options", out var value) && value.ValueKind == JsonValueKind.Object ? value : (JsonElement?)null;
        if (!input.TryGetProperty("timeoutMs", out var timeout) || timeout.ValueKind != JsonValueKind.Number ||
            !timeout.TryGetInt32(out var timeoutMs) || timeoutMs is < 1 or > 20_000)
            throw new InvalidDataException("Invalid SupraMark request timeout.");

        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(lifetimeToken, cancellation);
        deadline.CancelAfter(timeoutMs);
        var token = deadline.Token;
        var request = new ActrSupramarkRequest(operation, source, engine, options);
        var completion = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        try
        {
            owner.BeginInvoke((Action)(async () =>
            {
                try { completion.TrySetResult(await ProcessOnUiAsync(lane, request, token)); }
                catch (OperationCanceledException error) { completion.TrySetCanceled(error.CancellationToken); }
                catch (Exception error) { completion.TrySetException(error); }
            }));
        }
        catch (InvalidOperationException error) when (lifetimeToken.IsCancellationRequested)
        {
            throw new OperationCanceledException("The Windows SupraMark runtime is shutting down.", error, lifetimeToken);
        }
        try
        {
            return await completion.Task.WaitAsync(token).ConfigureAwait(false);
        }
        catch (OperationCanceledException error) when (!cancellation.IsCancellationRequested && !lifetimeToken.IsCancellationRequested)
        {
            throw new TimeoutException("The Windows SupraMark runtime timed out.", error);
        }
    }

    private async Task<string> ProcessOnUiAsync(Lane lane, ActrSupramarkRequest request, CancellationToken cancellation)
    {
        await lane.Gate.WaitAsync(cancellation);
        try
        {
            var web = lane.Controller?.CoreWebView2 ?? await OpenAsync(lane, cancellation);
            return await RequestAsync(web, request, cancellation);
        }
        catch (OperationCanceledException)
        {
            // WebView2 may still be running the cancelled script. Recreate the
            // controller on the next request so the lane starts with an idle page.
            lane.CloseController();
            throw;
        }
        finally
        {
            lane.Gate.Release();
        }
    }

    private async Task<CoreWebView2> OpenAsync(Lane lane, CancellationToken cancellation)
    {
        var folder = Path.Combine(Path.GetDirectoryName(ActrRendererPool.HelperPath())!, "Bundle", "GuestDiagrams");
        if (!File.Exists(Path.Combine(folder, "index.html")))
            throw new FileNotFoundException("The Windows SupraMark runtime assets are missing.", folder);

        // Separate browser processes keep synchronous chart engines from blocking the parser.
        var profile = Path.Combine(WindowsAppPaths.GetLocalAppDataRoot(), "SupraMark", lane.Name);
        var environment = lane.Environment ??= await CoreWebView2Environment.CreateAsync(userDataFolder: profile)
            .WaitAsync(cancellation);
        var options = environment.CreateCoreWebView2ControllerOptions();
        options.IsInPrivateModeEnabled = true;
        var created = await environment.CreateCoreWebView2ControllerAsync(owner.Handle, options);
        try
        {
            cancellation.ThrowIfCancellationRequested();
            created.IsVisible = false;
            var web = created.CoreWebView2;
            Configure(web, folder);
            await NavigateAsync(web, cancellation);
            lane.Controller = created;
            return web;
        }
        catch
        {
            created.Close();
            throw;
        }
    }

    private static void Configure(CoreWebView2 web, string folder)
    {
        web.Settings.AreHostObjectsAllowed = false;
        web.Settings.AreDefaultScriptDialogsEnabled = false;
        web.Settings.AreDevToolsEnabled = false;
        web.SetVirtualHostNameToFolderMapping(new Uri(Origin).Host, folder, CoreWebView2HostResourceAccessKind.Deny);
        web.NavigationStarting += (_, args) => args.Cancel = args.Uri != Page;
        web.NewWindowRequested += (_, args) => args.Handled = true;
        web.AddWebResourceRequestedFilter("*", CoreWebView2WebResourceContext.All, CoreWebView2WebResourceRequestSourceKinds.All);
        web.WebResourceRequested += (_, args) =>
        {
            if (!args.Request.Uri.StartsWith(Origin + "/", StringComparison.Ordinal))
                args.Response = web.Environment.CreateWebResourceResponse(null, 403, "Forbidden", "");
        };
    }

    private static async Task NavigateAsync(CoreWebView2 web, CancellationToken cancellation)
    {
        var ready = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        void Complete(object? sender, CoreWebView2NavigationCompletedEventArgs args)
        {
            if (!args.IsSuccess)
                ready.TrySetException(new IOException($"Could not load the Windows SupraMark runtime ({args.WebErrorStatus})."));
        }
        void ReceiveReady(object? sender, CoreWebView2WebMessageReceivedEventArgs args)
        {
            if (args.Source == Page && args.WebMessageAsJson == "\"ready\"") ready.TrySetResult();
        }
        web.NavigationCompleted += Complete;
        web.WebMessageReceived += ReceiveReady;
        try
        {
            web.Navigate(Page);
            await ready.Task.WaitAsync(cancellation);
        }
        finally
        {
            web.NavigationCompleted -= Complete;
            web.WebMessageReceived -= ReceiveReady;
        }
    }

    private async Task<string> RequestAsync(CoreWebView2 web, ActrSupramarkRequest request, CancellationToken cancellation)
    {
        var id = (++nextId).ToString(CultureInfo.InvariantCulture);
        var reply = new TaskCompletionSource<JsonElement>(TaskCreationOptions.RunContinuationsAsynchronously);
        void Receive(object? sender, CoreWebView2WebMessageReceivedEventArgs args)
        {
            if (args.Source != Page) return;
            using var document = JsonDocument.Parse(args.WebMessageAsJson);
            var message = document.RootElement;
            if (message.ValueKind == JsonValueKind.Object && message.TryGetProperty("id", out var token) &&
                token.ValueKind == JsonValueKind.String && token.GetString() == id)
                reply.TrySetResult(message.Clone());
        }
        web.WebMessageReceived += Receive;
        try
        {
            web.PostWebMessageAsJson(JsonSerializer.Serialize(new { id, request }, RequestJson));
            var message = await reply.Task.WaitAsync(cancellation);
            if (message.TryGetProperty("error", out var error))
                throw new InvalidDataException(error.GetString());
            if (!message.TryGetProperty("result", out var result) || result.ValueKind != JsonValueKind.String ||
                result.GetString() is not { Length: <= 12 * 1024 * 1024 } text)
                throw new InvalidDataException("The Windows SupraMark runtime returned an invalid result.");
            return text;
        }
        finally
        {
            web.WebMessageReceived -= Receive;
        }
    }

    public void Dispose()
    {
        if (disposed) return;
        disposed = true;
        lifetime.Cancel();
        parser.CloseController();
        diagrams.CloseController();
        owner.Dispose();
        lifetime.Dispose();
    }

    private sealed class Lane(string name)
    {
        public string Name { get; } = name;
        public SemaphoreSlim Gate { get; } = new(1);
        public CoreWebView2Environment? Environment { get; set; }
        public CoreWebView2Controller? Controller { get; set; }

        public void CloseController()
        {
            Controller?.Close();
            Controller = null;
        }
    }
}
