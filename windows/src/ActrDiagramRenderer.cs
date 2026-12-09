using System.Globalization;
using System.Text.Json;
using Microsoft.Web.WebView2.Core;

namespace Actrium.Windows;

internal sealed record ActrDiagramSource(string Markdown, bool? DisplayMath = null, bool Dark = false);

// Owns a local WebView for the SupraMark diagram and math engines.
internal sealed class ActrDiagramRenderer(Form owner, Func<Task<CoreWebView2Environment>> environment) : IDisposable
{
    private const string Origin = "https://actrium-diagrams.invalid";
    private const string Page = Origin + "/index.html";
    private readonly SemaphoreSlim gate = new(1);
    private readonly CancellationTokenSource lifetime = new();
    private CoreWebView2Controller? controller;
    private long nextId;
    private bool disposed;

    public async Task<object?> RenderAsync(ActrDiagramSource source, CancellationToken cancellation)
    {
        ObjectDisposedException.ThrowIf(disposed, this);
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token, cancellation);
        await gate.WaitAsync(deadline.Token);
        deadline.CancelAfter(TimeSpan.FromSeconds(20));
        try
        {
            var web = controller?.CoreWebView2 ?? await OpenAsync(deadline.Token);
            return await RequestAsync(web, source, deadline.Token);
        }
        catch (OperationCanceledException error)
        {
            CloseController();
            if (cancellation.IsCancellationRequested || disposed) throw;
            throw new TimeoutException("The Windows diagram renderer timed out.", error);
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
            throw new FileNotFoundException("The Windows diagram renderer assets are missing.", folder);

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
        web.SetVirtualHostNameToFolderMapping("actrium-diagrams.invalid", folder, CoreWebView2HostResourceAccessKind.Deny);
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
            if (args.IsSuccess) ready.TrySetResult();
            else ready.TrySetException(new IOException($"Could not load the Windows diagram renderer ({args.WebErrorStatus})."));
        }
        web.NavigationCompleted += Complete;
        try
        {
            web.Navigate(Page);
            await ready.Task.WaitAsync(cancellation);
        }
        finally
        {
            web.NavigationCompleted -= Complete;
        }
    }

    private async Task<JsonElement> RequestAsync(CoreWebView2 web, ActrDiagramSource source, CancellationToken cancellation)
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
            web.PostWebMessageAsJson(JsonSerializer.Serialize(new
            {
                id, markdown = source.Markdown, displayMath = source.DisplayMath, dark = source.Dark,
            }));
            var message = await reply.Task.WaitAsync(cancellation);
            if (message.TryGetProperty("error", out var error))
                throw new InvalidDataException(error.GetString());
            var image = message.GetProperty("image");
            if (image.GetProperty("uri").GetString() is not { Length: <= 12 * 1024 * 1024 } uri ||
                !uri.StartsWith("data:image/png;base64,", StringComparison.Ordinal))
                throw new InvalidDataException("The Windows diagram renderer returned an invalid image.");
            return image;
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
