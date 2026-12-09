using System.Globalization;
using System.Text.Json;
using Microsoft.Web.WebView2.Core;

namespace Actrium.Windows;

internal sealed record ActrSupramarkRequest(string Operation, string Source, string? Engine, JsonElement? Options);

// Hosts the offline WASM runtime for the renderer's SupraMark adapters.
internal sealed class ActrSupramarkRuntime(Form owner, Func<Task<CoreWebView2Environment>> environment) : IDisposable
{
    private const string Origin = "https://actrium-supramark.invalid";
    private const string Page = Origin + "/index.html";
    private static readonly JsonSerializerOptions RequestJson = new(JsonSerializerDefaults.Web);
    private readonly SemaphoreSlim gate = new(1);
    private readonly CancellationTokenSource lifetime = new();
    private CoreWebView2Controller? controller;
    private long nextId;
    private bool disposed;

    public async Task<object?> ProcessAsync(ActrSupramarkRequest request, CancellationToken cancellation)
    {
        ObjectDisposedException.ThrowIf(disposed, this);
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token, cancellation);
        await gate.WaitAsync(deadline.Token);
        deadline.CancelAfter(TimeSpan.FromSeconds(20));
        try
        {
            var web = controller?.CoreWebView2 ?? await OpenAsync(deadline.Token);
            return await RequestAsync(web, request, deadline.Token);
        }
        catch (OperationCanceledException error)
        {
            CloseController();
            if (cancellation.IsCancellationRequested || disposed) throw;
            throw new TimeoutException("The Windows SupraMark runtime timed out.", error);
        }
        finally
        {
            gate.Release();
        }
    }

    private async Task<CoreWebView2> OpenAsync(CancellationToken cancellation)
    {
        var folder = Path.Combine(Path.GetDirectoryName(ActrRendererPool.HelperPath())!, "Bundle", "GuestDiagrams");
        if (!File.Exists(Path.Combine(folder, "index.html")))
            throw new FileNotFoundException("The Windows SupraMark runtime assets are missing.", folder);

        var webEnvironment = await environment().WaitAsync(cancellation);
        var created = await webEnvironment.CreateCoreWebView2ControllerAsync(owner.Handle);
        try
        {
            cancellation.ThrowIfCancellationRequested();
            created.IsVisible = false;
            var web = created.CoreWebView2;
            Configure(web, folder);
            await NavigateAsync(web, cancellation);
            controller = created;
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

    private void CloseController()
    {
        controller?.Close();
        controller = null;
    }

    public void Dispose()
    {
        if (disposed) return;
        disposed = true;
        lifetime.Cancel();
        CloseController();
        lifetime.Dispose();
    }
}
