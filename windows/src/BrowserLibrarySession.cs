using System.Text.Json;

namespace Actrium.Windows;

internal sealed class BrowserLibrarySession : IDisposable
{
    private const string ProcessGroup = "system.*";
    private readonly CancellationTokenSource lifetime = new();
    private readonly CancellationToken closed;
    private readonly bool canRemove;
    private readonly Func<BrowserLibrarySession, JsonElement, CancellationToken, Task<object?>> dispatch;
    private readonly TaskCompletionSource firstFrame = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private ActrRendererView? renderer;
    private bool disposed;

    public BrowserLibrarySession(string address, BrowserLibrarySnapshot snapshot, bool canRemove,
        Func<BrowserLibrarySession, JsonElement, CancellationToken, Task<object?>> dispatch)
    {
        Address = address;
        Snapshot = snapshot;
        this.canRemove = canRemove;
        this.dispatch = dispatch;
        closed = lifetime.Token;
    }

    public string Address { get; }
    public BrowserLibrarySnapshot Snapshot { get; private set; }
    public IActrTabPresentation Presentation { get; } = new ActrChildWindowPresentation();
    public bool IsReady { get; private set; }

    public async Task StartAsync(Guid tabId, long generation, string profile)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(closed);
        deadline.CancelAfter(TimeSpan.FromSeconds(30));
        var view = ActrRendererPool.Shared.Rent(ProcessGroup, profile, tabId, generation, ReceiveAsync);
        renderer = view;
        var props = new { view = view.Id, library = new { snapshot = Snapshot, canRemove } };
        await OpenViewAsync(view, props, deadline.Token);
        var completed = await Task.WhenAny(firstFrame.Task, view.Stopped, Presentation.Failed).WaitAsync(deadline.Token);
        if (completed is Task<string> failure)
            throw new IOException(await failure);
        await firstFrame.Task;
        IsReady = true;
    }

    private async Task OpenViewAsync(ActrRendererView view, object props, CancellationToken cancellation)
    {
        try
        {
            await view.SendAsync("open", new { props }, cancellation);
        }
        catch (IOException error)
        {
            throw new IOException($"Could not open the RNW view. {error.Message}", error);
        }

        try
        {
            await Presentation.AttachAsync(view, cancellation);
        }
        catch (IOException error)
        {
            throw new IOException($"Could not attach the RNW view. {error.Message}", error);
        }
    }

    public async Task<string?> WaitForFailureAsync()
    {
        try
        {
            var failed = await Task.WhenAny(renderer!.Stopped, Presentation.Failed).WaitAsync(closed);
            return await failed;
        }
        catch (OperationCanceledException) when (disposed)
        {
            return null;
        }
    }

    public BrowserLibrarySnapshot UpdateSnapshot(BrowserLibrarySnapshot value)
    {
        Snapshot = value with { Revision = Snapshot.Revision + 1 };
        return Snapshot;
    }

    public Task PublishSnapshotAsync() => renderer!.PublishAsync("librarySnapshot", Snapshot);

    private async Task<object?> ReceiveAsync(JsonElement request, CancellationToken cancellation)
    {
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(closed, cancellation);
        linked.Token.ThrowIfCancellationRequested();
        if (request.GetProperty("method").GetString() != "loaded")
            return await dispatch(this, request, linked.Token).ConfigureAwait(false);

        if (request.TryGetProperty("error", out var error) && error.ValueKind == JsonValueKind.String)
            firstFrame.TrySetException(new IOException(error.GetString()));
        else
            firstFrame.TrySetResult();
        return null;
    }

    public void Dispose()
    {
        if (disposed)
            return;
        disposed = true;
        lifetime.Cancel();
        lifetime.Dispose();
        _ = CloseAsync();
    }

    private async Task CloseAsync()
    {
        try
        {
            if (renderer is { } view)
                await view.DisposeAsync();
        }
        finally
        {
            Presentation.Dispose();
        }
    }
}
