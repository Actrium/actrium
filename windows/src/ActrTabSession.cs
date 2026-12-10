using System.Diagnostics;
using System.Globalization;
using System.Text.Json;

namespace Actrium.Windows;

internal sealed record ActrRendererFailure(string Code, string Reason, bool RetryRenderer);

internal sealed class ActrTabSession : IDisposable
{
    private readonly CancellationTokenSource lifetime = new();
    private readonly TaskCompletionSource firstFrame = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly TaskCompletionSource<string> guestFailed = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly Func<JsonElement, CancellationToken, Task<object?>>? broker;
    private readonly Func<ValueTask>? closeBroker;
    private readonly ActrTabStorage? storage;
    private readonly Action? deactivate;
    private ActrRendererView? renderer;
    private string title;
    private bool permissionUpdatesReady;
    private int disposed;

    public ActrTabSession(IActrTabPresentation presentation, VerifiedActrLaunch package, string address,
        Func<JsonElement, CancellationToken, Task<object?>>? broker = null, Func<ValueTask>? closeBroker = null,
        ActrTabStorage? storage = null, Action? deactivate = null)
    {
        Presentation = presentation;
        Package = package;
        Address = address;
        title = package.Title;
        this.broker = broker;
        this.closeBroker = closeBroker;
        this.storage = storage;
        this.deactivate = deactivate;
    }

    public IActrTabPresentation Presentation { get; }
    public VerifiedActrLaunch Package { get; }
    public string Address { get; }
    public string Title => title;
    public ActrGuestPermissions? GuestPermissions { get; init; }
    public int? RendererPid => renderer?.ProcessId;
    public Task<ActrRendererFailure>? RendererStopped { get; private set; }

    public void SetTitle(string value) => title = string.IsNullOrWhiteSpace(value) ? Package.Title : value.Trim();

    public void SetActive(bool active)
    {
        if (!active) deactivate?.Invoke();
        Presentation.SetActive(active);
    }

    public async Task StartAsync(Guid tabId, long generation, string profile, CancellationToken cancellation)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token, cancellation);
        deadline.CancelAfter(TimeSpan.FromSeconds(30));
        try
        {
            var view = ActrRendererPool.Shared.Rent(Package.Fingerprint, profile, tabId, generation, ReceiveAsync);
            renderer = view;
            RendererStopped = ObservePresentationAsync(view.Stopped);
            var openingPermissions = GuestPermissions?.ReadSnapshot() ?? ActrGuestPermissionSnapshot.Empty;
            if (GuestPermissions is not null)
                GuestPermissions.SnapshotChanged += OnGuestPermissionsChanged;
            var props = BuildProps(view.Id, tabId, generation, openingPermissions);
            await view.SendAsync("open", new { props }, deadline.Token);
            await Presentation.AttachAsync(view, deadline.Token);
            Presentation.SetActive(true);
            var completed = await Task.WhenAny(firstFrame.Task, view.Stopped).WaitAsync(deadline.Token);
            if (completed == view.Stopped)
                throw new ActrOpenException(ActrOpenFailure.GuestStartFailed, await view.Stopped);
            await firstFrame.Task;
            permissionUpdatesReady = true;
            // Changes during open may precede the renderer's event listener.
            if (GuestPermissions?.CurrentSnapshot is { } current && current.Revision > openingPermissions.Revision)
                await PublishGuestPermissionsAsync(current);
        }
        catch (OperationCanceledException error) when (!lifetime.IsCancellationRequested && !cancellation.IsCancellationRequested)
        {
            throw new ActrOpenException(ActrOpenFailure.GuestStartFailed, "The ACTR renderer did not produce a first frame within 30 seconds.", error);
        }
        catch (Exception error) when (error is IOException and not ActrOpenException
            or InvalidOperationException or NotSupportedException or System.ComponentModel.Win32Exception)
        {
            throw new ActrOpenException(ActrOpenFailure.GuestStartFailed, "The ACTR renderer could not start.", error);
        }
    }

    private async Task<ActrRendererFailure> ObservePresentationAsync(Task<string> stopped)
    {
        try
        {
            var ended = await Task.WhenAny(stopped, Presentation.Failed, guestFailed.Task)
                .WaitAsync(lifetime.Token).ConfigureAwait(false);
            var result = await ended.ConfigureAwait(false);
            return ended == guestFailed.Task
                ? new ActrRendererFailure(result, "The ACTR Guest stopped.", RetryRenderer: false)
                : new ActrRendererFailure(ActrOpenFailure.GuestCrashed, result, RetryRenderer: true);
        }
        catch (OperationCanceledException) when (lifetime.IsCancellationRequested)
        {
            return new ActrRendererFailure(ActrOpenFailure.GuestCrashed, "The ACTR tab closed.", RetryRenderer: false);
        }
    }

    private object BuildProps(string view, Guid tabId, long generation, ActrGuestPermissionSnapshot permissions)
    {
        var type = Package.ActorType;
        var slash = type.IndexOf('/');
        var at = type.LastIndexOf('@');
        var majorVersion = int.Parse(type[(at + 1)..].Split('.')[0], CultureInfo.InvariantCulture);
        var declarations = Package.RequiredCapabilities.Concat(Package.OptionalCapabilities).ToArray();
        var snapshot = JsonSerializer.Serialize(new
        {
            schemaVersion = 1,
            revision = permissions.Revision,
            subject = new { publisher = type[..slash], program = type[(slash + 1)..at], majorVersion, packageDigest = Package.Digest },
            audience = "third_party",
            declaredCapabilities = declarations,
            grants = permissions.Grants,
            platform = new Dictionary<string, string>(),
            session = new { generation, state = "active", allowedCapabilities = declarations },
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
                optionalPermissions = Package.OptionalCapabilities,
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
            if (request.TryGetProperty("error", out var error) && error.ValueKind == JsonValueKind.String)
            {
                var code = request.TryGetProperty("errorCode", out var reported) && reported.ValueKind == JsonValueKind.String
                    ? reported.GetString()
                    : null;
                if (!firstFrame.TrySetException(new ActrOpenException(code ?? ActrOpenFailure.GuestStartFailed, "The ACTR Guest could not render."))
                    && firstFrame.Task.IsCompletedSuccessfully)
                    guestFailed.TrySetResult(code ?? ActrOpenFailure.GuestCrashed);
            }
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

    private void OnGuestPermissionsChanged(ActrGuestPermissionSnapshot snapshot)
    {
        if (permissionUpdatesReady)
            _ = PublishGuestPermissionsAsync(snapshot);
    }

    private async Task PublishGuestPermissionsAsync(ActrGuestPermissionSnapshot snapshot)
    {
        try { await PublishAsync("guestPermissions", snapshot); }
        catch (Exception error) when (error is IOException or OperationCanceledException or ObjectDisposedException)
        {
            Trace.TraceWarning("Could not deliver ACTR Guest permissions to the renderer ({0}).", error.GetType().Name);
        }
    }

    public void Dispose()
    {
        if (Interlocked.Exchange(ref disposed, 1) != 0)
            return;
        if (GuestPermissions is not null)
            GuestPermissions.SnapshotChanged -= OnGuestPermissionsChanged;
        lifetime.Cancel();
        try
        {
            storage?.Dispose();
        }
        finally
        {
            _ = StopAsync();
        }
    }

    private async Task StopAsync()
    {
        try
        {
            if (renderer is not null)
                await renderer.DisposeAsync();
        }
        finally
        {
            try
            {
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
}
