using System.Globalization;
using System.Text.Json;

namespace Actrium.Windows;

internal sealed class ActrTabSession : IDisposable
{
    private readonly CancellationTokenSource lifetime = new();
    private readonly TaskCompletionSource firstFrame = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly Func<JsonElement, CancellationToken, Task<object?>>? broker;
    private readonly Func<ValueTask>? closeBroker;
    private readonly ActrTabStorage? storage;
    private ActrRendererView? renderer;
    private string title;
    private int disposed;

    public ActrTabSession(IActrTabPresentation presentation, VerifiedActrLaunch package, string address,
        Func<JsonElement, CancellationToken, Task<object?>>? broker = null, Func<ValueTask>? closeBroker = null,
        ActrTabStorage? storage = null)
    {
        Presentation = presentation;
        Package = package;
        Address = address;
        title = package.Title;
        this.broker = broker;
        this.closeBroker = closeBroker;
        this.storage = storage;
    }

    public IActrTabPresentation Presentation { get; }
    public VerifiedActrLaunch Package { get; }
    public string Address { get; }
    public string Title => title;
    public int? RendererPid => renderer?.ProcessId;
    public Task<string>? RendererStopped { get; private set; }

    public async Task StartAsync(Guid tabId, long generation, string profile, CancellationToken cancellation)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token, cancellation);
        deadline.CancelAfter(TimeSpan.FromSeconds(30));
        var view = ActrRendererPool.Shared.Rent(Package.Fingerprint, profile, tabId, generation, ReceiveAsync);
        renderer = view;
        RendererStopped = ObservePresentationAsync(view.Stopped);
        var props = BuildProps(view.Id, tabId, generation);
        await view.SendAsync("open", new { props }, deadline.Token);
        await Presentation.AttachAsync(view, deadline.Token);
        Presentation.SetActive(true);
        var completed = await Task.WhenAny(firstFrame.Task, view.Stopped).WaitAsync(deadline.Token);
        if (completed == view.Stopped)
            throw new IOException(await view.Stopped);
        await firstFrame.Task;
    }

    private async Task<string> ObservePresentationAsync(Task<string> stopped)
    {
        try
        {
            var ended = await Task.WhenAny(stopped, Presentation.Failed).WaitAsync(lifetime.Token).ConfigureAwait(false);
            return await ended.ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (lifetime.IsCancellationRequested)
        {
            return "The ACTR tab closed.";
        }
    }

    private object BuildProps(string view, Guid tabId, long generation)
    {
        var type = Package.ActorType;
        var slash = type.IndexOf('/');
        var at = type.LastIndexOf('@');
        var majorVersion = int.Parse(type[(at + 1)..].Split('.')[0], CultureInfo.InvariantCulture);
        var snapshot = JsonSerializer.Serialize(new
        {
            schemaVersion = 1,
            revision = 1,
            subject = new { publisher = type[..slash], program = type[(slash + 1)..at], majorVersion, packageDigest = Package.Digest },
            audience = "third_party",
            declaredCapabilities = Package.RequiredCapabilities,
            grants = new Dictionary<string, string>(),
            platform = new Dictionary<string, string>(),
            session = new { generation, state = "active", allowedCapabilities = Package.RequiredCapabilities },
        });
        return new
        {
            view,
            tab = new
            {
                id = tabId.ToString("D"),
                appId = type,
                title,
                url = Address,
                reloadKey = generation,
                guestScript = Package.GuestScript,
                capabilityManifestJSON = Package.CapabilityManifestJson,
                capabilitySnapshotJSON = snapshot,
                localStorageDocumentId = storage?.DocumentId,
                permissions = Package.RequiredCapabilities,
                backgroundColor = "#ffffff",
            },
        };
    }

    private async Task<object?> ReceiveAsync(JsonElement request, CancellationToken cancellation)
    {
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token, cancellation);
        linked.Token.ThrowIfCancellationRequested();
        var method = request.GetProperty("method").GetString();
        if (method == "loaded")
        {
            if (request.TryGetProperty("error", out var error))
                firstFrame.TrySetException(new InvalidOperationException(error.GetString()));
            else
                firstFrame.TrySetResult();
            return null;
        }
        if (method == "storage.perform" && storage is not null)
            return storage.Perform(request.GetProperty("payload"));
        if (broker is null)
            throw new InvalidOperationException("The ACTR tab does not have a Host capability broker.");
        return await broker(request, linked.Token).ConfigureAwait(false);
    }

    public Task PublishAsync(string kind, object value) =>
        renderer?.PublishAsync(kind, value) ?? Task.CompletedTask;

    public void Dispose()
    {
        if (Interlocked.Exchange(ref disposed, 1) != 0)
            return;
        lifetime.Cancel();
        _ = StopAsync();
    }

    private async Task StopAsync()
    {
        try
        {
            if (renderer is not null)
                await renderer.DisposeAsync();
            if (closeBroker is not null)
                await closeBroker();
        }
        finally
        {
            Presentation.Dispose();
            Package.Dispose();
        }
    }
}
