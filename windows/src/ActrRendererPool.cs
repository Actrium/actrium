using System.Collections.Concurrent;
using System.Diagnostics;
using System.Text.Json;

namespace Actrium.Windows;

internal sealed class ActrRendererPool
{
    public static ActrRendererPool Shared { get; } = new();

    private readonly object gate = new();
    private readonly Dictionary<(string Fingerprint, string Profile), ActrRendererProcess> groups = [];

    public ActrRendererView Rent(string fingerprint, string profile, Guid tabId, long generation,
        Func<JsonElement, CancellationToken, Task<object?>> receive)
    {
        lock (gate)
        {
            var key = (fingerprint, profile);
            if (!groups.TryGetValue(key, out var process) || !process.AcceptingViews)
            {
                process = new ActrRendererProcess(HelperPath());
                groups[key] = process;
            }
            var id = $"{tabId:N}.{generation}";
            var view = new ActrRendererView(process, id, receive, () => Release(key, process, id));
            process.Add(id, view.ReceiveAsync);
            return view;
        }
    }

    private void Release((string Fingerprint, string Profile) key, ActrRendererProcess process, string view)
    {
        lock (gate)
        {
            process.Remove(view);
            if (process.ViewCount != 0)
                return;
            if (groups.GetValueOrDefault(key) == process)
                groups.Remove(key);
        }
        process.Stop();
    }

    private static string HelperPath()
    {
        var path = Environment.GetEnvironmentVariable("ACTRIUM_WINDOWS_RNW_HELPER");
        if (string.IsNullOrWhiteSpace(path))
            path = Path.Combine(AppContext.BaseDirectory, "rnw", "ActriumRnwHelper.exe");
        if (!Path.IsPathFullyQualified(path) || !File.Exists(path))
            throw new FileNotFoundException("The Windows RNW Helper executable is unavailable.", path);
        return path;
    }
}

internal sealed class ActrRendererView(ActrRendererProcess process, string id,
    Func<JsonElement, CancellationToken, Task<object?>> receive, Action release) : IAsyncDisposable
{
    private int closed;

    public string Id { get; } = id;
    public int ProcessId => process.ProcessId;
    public Task<string> Stopped => process.Stopped;

    public Task<JsonElement> SendAsync<T>(string type, T? data, CancellationToken cancellation = default)
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref closed) != 0, this);
        return cancellation.CanBeCanceled
            ? process.CommandAsync(type, Id, data, cancellation)
            : SendWithDeadlineAsync(type, data);
    }

    private async Task<JsonElement> SendWithDeadlineAsync<T>(string type, T? data)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        try
        {
            return await process.CommandAsync(type, Id, data, timeout.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException error) when (timeout.IsCancellationRequested)
        {
            throw new IOException($"The Windows RNW Helper did not respond to '{type}' within 5 seconds.", error);
        }
    }

    internal Task<object?> ReceiveAsync(JsonElement request, CancellationToken token)
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref closed) != 0, this);
        return receive(request, token);
    }

    public Task PublishAsync(string kind, object value)
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref closed) != 0, this);
        return process.PublishAsync(Id, kind, value);
    }

    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref closed, 1) != 0)
            return;
        try
        {
            if (!process.Stopped.IsCompleted)
            {
                await process.CommandAsync<object>("close", Id, null, CancellationToken.None,
                    TimeSpan.FromSeconds(2)).ConfigureAwait(false);
            }
        }
        catch (Exception error) when (error is IOException or InvalidOperationException or TimeoutException)
        {
            // A missing acknowledgement says nothing about the other views.
            process.Retire();
            Trace.TraceWarning("Renderer {0} could not confirm close for {1} ({2}).",
                ProcessId, Id, error.GetType().Name);
        }
        finally
        {
            release();
        }
    }
}

internal sealed class ActrRendererProcess
{
    private readonly Process child;
    private readonly Stream outgoing;
    private readonly Stream incoming;
    private readonly SemaphoreSlim writer = new(1, 1);
    private bool sentFirstFrame;
    private readonly CancellationTokenSource lifetime = new();
    private readonly TaskCompletionSource<string> stopped = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly ConcurrentDictionary<string, TaskCompletionSource<JsonElement>> pending = new();
    private readonly ConcurrentDictionary<string, Func<JsonElement, CancellationToken, Task<object?>>> views = new();
    private readonly int processId;
    private long nextId;
    private int stopping;
    private int retired;

    public bool AcceptingViews => Volatile.Read(ref retired) == 0 && Volatile.Read(ref stopping) == 0;

    public void Retire() => Interlocked.Exchange(ref retired, 1);

    public ActrRendererProcess(string helperPath)
    {
        child = Process.Start(new ProcessStartInfo(helperPath)
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            WorkingDirectory = Path.GetDirectoryName(helperPath)!,
        }) ?? throw new InvalidOperationException("The Windows RNW Helper could not be started.");
        processId = child.Id;
        outgoing = child.StandardInput.BaseStream;
        incoming = child.StandardOutput.BaseStream;
        _ = Task.Run(ReadAsync);
    }

    public int ProcessId => processId;
    public int ViewCount => views.Count;
    public Task<string> Stopped => stopped.Task;

    public void Add(string view, Func<JsonElement, CancellationToken, Task<object?>> receive)
    {
        if (!views.TryAdd(view, receive))
            throw new InvalidOperationException("The ACTR view generation is already in use.");
    }

    public void Remove(string view) => views.TryRemove(view, out _);

    public async Task<JsonElement> CommandAsync<T>(string type, string view, T? data, CancellationToken cancellation,
        TimeSpan? replyTimeout = null)
    {
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token, cancellation);
        var id = Interlocked.Increment(ref nextId).ToString(System.Globalization.CultureInfo.InvariantCulture);
        var completion = new TaskCompletionSource<JsonElement>(TaskCreationOptions.RunContinuationsAsynchronously);
        pending[id] = completion;
        try
        {
            await WriteAsync(new { type, view, id, data }, linked.Token).ConfigureAwait(false);
            return await completion.Task.WaitAsync(replyTimeout ?? Timeout.InfiniteTimeSpan, linked.Token)
                .ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (!cancellation.IsCancellationRequested)
        {
            throw new IOException(await stopped.Task.ConfigureAwait(false));
        }
        finally
        {
            pending.TryRemove(id, out _);
        }
    }

    public Task PublishAsync(string view, string kind, object value) =>
        WriteAsync(new { type = "event", view, kind, value }, lifetime.Token);

    private async Task WriteAsync<T>(T message, CancellationToken cancellation)
    {
        await writer.WaitAsync(cancellation).ConfigureAwait(false);
        // Caller cancellation can stop waiting, but cannot abandon a partial frame.
        // The frame owns the writer until the pipe completes or the connection dies.
        await WriteFrameAsync(message, cancellation).WaitAsync(cancellation).ConfigureAwait(false);
    }

    private async Task WriteFrameAsync<T>(T message, CancellationToken cancellation)
    {
        try
        {
            var data = ActrRendererProtocol.Encode(message);
            cancellation.ThrowIfCancellationRequested();
            using var stalled = new CancellationTokenSource();
            using var registration = stalled.Token.Register(() => Stop("The renderer pipe stopped accepting data."));
            // RNW initializes its compositor before reading the first Guest frame.
            // Allow the startup deadline there, then enforce the normal stall limit.
            var timeout = TimeSpan.FromSeconds(sentFirstFrame ? 5 : 30);
            await ActrRendererProtocol.WriteFrameAsync(outgoing, data, lifetime.Token,
                () => stalled.CancelAfter(timeout)).ConfigureAwait(false);
            sentFirstFrame = true;
        }
        catch (Exception error) when (error is IOException or ObjectDisposedException)
        {
            Stop(error.Message);
            throw new OperationCanceledException("The renderer pipe closed.", error, lifetime.Token);
        }
        finally
        {
            writer.Release();
        }
    }

    private async Task ReadAsync()
    {
        var reason = "The Windows RNW Helper disconnected.";
        try
        {
            while (true)
            {
                using var frame = await ActrRendererProtocol.ReadAsync(incoming, lifetime.Token,
                    ActrRendererProtocol.MaximumRendererReplyBytes).ConfigureAwait(false);
                if (frame is null)
                    break;
                var value = frame.RootElement;
                switch (value.GetProperty("type").GetString())
                {
                    case "reply":
                        Complete(value);
                        break;
                    case "request":
                        var request = value.Clone();
                        _ = Task.Run(() => ReceiveAsync(request));
                        break;
                    case "fatal":
                        throw new IOException(value.GetProperty("error").GetString());
                    default:
                        throw new InvalidDataException("The ACTR renderer sent an unknown message type.");
                }
            }
        }
        catch (Exception error) when (error is not OperationCanceledException)
        {
            reason = error.Message;
        }
        catch (OperationCanceledException) when (lifetime.IsCancellationRequested)
        {
        }
        finally
        {
            Stop(reason, checkExit: true);
            incoming.Dispose();
            await writer.WaitAsync().ConfigureAwait(false);
            try { outgoing.Dispose(); }
            finally { writer.Release(); }
        }
    }

    private void Complete(JsonElement value)
    {
        if (value.GetProperty("id").GetString() is not { } id || !pending.TryRemove(id, out var request))
            return;
        if (value.TryGetProperty("error", out var error))
            request.TrySetException(new InvalidOperationException(error.GetString()));
        else
            request.TrySetResult(value.GetProperty("result").Clone());
    }

    private async Task ReceiveAsync(JsonElement value)
    {
        if (!value.TryGetProperty("id", out var token) || token.ValueKind != JsonValueKind.String)
        {
            Stop();
            return;
        }
        var id = token.GetString();
        try
        {
            if (value.GetProperty("view").GetString() is not { } view
                || !views.TryGetValue(view, out var receive))
                throw new InvalidOperationException("The ACTR view generation has closed.");
            var response = await receive(value, lifetime.Token).ConfigureAwait(false);
            using var retained = response as ActrRendererReply;
            var result = retained is null ? response : retained.Value;
            await WriteAsync(new { type = "reply", id, result }, lifetime.Token).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            try
            {
                await WriteAsync(new { type = "reply", id, error = error.Message }, lifetime.Token).ConfigureAwait(false);
            }
            catch (Exception failure) when (failure is IOException or ObjectDisposedException or OperationCanceledException)
            {
                Stop();
            }
        }
    }

    public void Stop(string reason = "The Windows RNW Helper closed.", bool checkExit = false)
    {
        // Only the caller that wins shutdown may inspect, kill or dispose the child.
        if (Interlocked.Exchange(ref stopping, 1) != 0)
            return;
        try
        {
            if (checkExit && child.WaitForExit(100) && child.ExitCode != 0)
                reason = $"The Windows RNW Helper exited with code 0x{child.ExitCode:X8}.";
            if (!child.HasExited)
                child.Kill();
        }
        catch (InvalidOperationException) when (child.HasExited)
        {
            // The child exited between HasExited and Kill.
        }
        catch (System.ComponentModel.Win32Exception error)
        {
            reason = $"Could not stop renderer {processId}: {error.Message}";
            Trace.TraceError(reason);
        }
        finally
        {
            child.Dispose();
            stopped.TrySetResult(reason);
            lifetime.Cancel();
        }
    }
}
