#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
using System.Diagnostics;
using System.Threading.Channels;
using uniffi.actr;

namespace Actrium.Windows;

internal sealed class ActrServicePeerLostException()
    : IOException("The Service for this reply stream is unavailable.")
{
    public const string Code = "realm_service_peer_lost";
}

internal sealed class ActrRealmReplyStreams(
    ActrId peer,
    Func<string, ActrId, ServiceReplyStreamCallback, Task> register,
    Func<string, Task> unregister,
    Func<uint, Task<ActrId[]>> discover,
    Func<TimeSpan, CancellationToken, Task>? waitForCheck = null) : IAsyncDisposable
{
    private const int DiscoveryLimit = 64; // The signaling server caps ranked candidates here.
    private readonly SemaphoreSlim gate = new(1, 1);
    private readonly ReplyActivity activity = new();
    private readonly Dictionary<string, ReplyStream> streams = new(StringComparer.Ordinal);
    private CancellationTokenSource? peerMonitor;

    public async Task<ChannelReader<DataChunk>> RegisterAsync(string streamId, CancellationToken cancellation)
    {
        await gate.WaitAsync(cancellation).ConfigureAwait(false);
        try
        {
            cancellation.ThrowIfCancellationRequested();
            // A failed native teardown still owns this ID.
            if (streams.TryGetValue(streamId, out var old) && old.Retired)
                await RemoveNativeAsync(streamId).ConfigureAwait(false);
            if (streams.Count >= 64 || streams.ContainsKey(streamId))
                throw new InvalidDataException("The tab cannot register another Service reply stream with this ID.");

            var stream = new ReplyStream(activity, peer);
            await register(streamId, peer, stream).ConfigureAwait(false);
            streams.Add(streamId, stream);
            if (cancellation.IsCancellationRequested)
            {
                stream.Retire();
                await RemoveNativeAsync(streamId).ConfigureAwait(false);
                cancellation.ThrowIfCancellationRequested();
            }
            if (peerMonitor is null)
            {
                peerMonitor = new CancellationTokenSource();
                _ = MonitorPeerAsync(peerMonitor);
            }
            return stream.Reader;
        }
        finally
        {
            gate.Release();
        }
    }

    public async Task UnregisterAsync(string streamId, ChannelReader<DataChunk> reader, CancellationToken cancellation)
    {
        await gate.WaitAsync(cancellation).ConfigureAwait(false);
        try
        {
            if (!streams.TryGetValue(streamId, out var stream) || stream.Reader != reader)
                return;
            stream.Retire();
            if (streams.Values.All(stream => stream.Retired))
                StopMonitor();
            await RemoveNativeAsync(streamId).ConfigureAwait(false);
        }
        finally
        {
            gate.Release();
        }
    }

    private async Task RemoveNativeAsync(string streamId)
    {
        await unregister(streamId).ConfigureAwait(false);
        streams.Remove(streamId);
    }

    public async ValueTask DisposeAsync()
    {
        await gate.WaitAsync().ConfigureAwait(false);
        try
        {
            StopMonitor();
            foreach (var stream in streams.Values)
                stream.Retire();
            streams.Clear();
        }
        finally
        {
            gate.Release();
        }
    }

    private void StopMonitor()
    {
        var monitor = peerMonitor;
        peerMonitor = null;
        monitor?.Cancel();
    }

    private async Task MonitorPeerAsync(CancellationTokenSource monitor)
    {
        var cancellation = monitor.Token;
        try
        {
            await WatchForPeerLossAsync(cancellation).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (cancellation.IsCancellationRequested)
        {
        }
        finally
        {
            await gate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (peerMonitor == monitor)
                    peerMonitor = null;
                monitor.Dispose();
            }
            finally
            {
                gate.Release();
            }
        }
    }

    private async Task WatchForPeerLossAsync(CancellationToken cancellation)
    {
        long? previousMiss = null;
        for (var seconds = 5; ; seconds = Math.Min(seconds * 2, 30))
        {
            var delay = TimeSpan.FromSeconds(seconds);
            await (waitForCheck ?? Task.Delay)(delay, cancellation).ConfigureAwait(false);
            cancellation.ThrowIfCancellationRequested();
            var progress = Volatile.Read(ref activity.Version);
            var missing = false;
            try
            {
                var candidates = await discover(DiscoveryLimit).WaitAsync(cancellation).ConfigureAwait(false);
                missing = candidates.Length < DiscoveryLimit && !candidates.Contains(peer);
            }
            catch (ActrException error)
            {
                Trace.TraceWarning("Could not check the Service reply peer: {0}", error.Message);
            }
            // Direct reply data can still arrive while the peer is missing from signaling.
            if (missing && previousMiss == progress &&
                await FailRepliesIfSilentAsync(progress, cancellation).ConfigureAwait(false))
                return;
            previousMiss = missing && Volatile.Read(ref activity.Version) == progress ? progress : null;
        }
    }

    private async Task<bool> FailRepliesIfSilentAsync(long progress, CancellationToken cancellation)
    {
        await gate.WaitAsync(cancellation).ConfigureAwait(false);
        try
        {
            cancellation.ThrowIfCancellationRequested();
            KeyValuePair<string, ReplyStream>[] active;
            lock (activity)
            {
                if (progress != activity.Version)
                    return false;
                peerMonitor = null;
                active = streams.Where(entry => !entry.Value.Retired).ToArray();
                foreach (var (_, stream) in active)
                    stream.Retire(new ActrServicePeerLostException());
            }
            foreach (var (streamId, _) in active)
            {
                try
                {
                    await RemoveNativeAsync(streamId).ConfigureAwait(false);
                }
                catch (ActrException error)
                {
                    Trace.TraceWarning("Could not unregister the Service reply stream: {0}", error.Message);
                }
            }
            return true;
        }
        finally
        {
            gate.Release();
        }
    }

    private sealed class ReplyActivity
    {
        public long Version;
    }

    private sealed class ReplyStream(ReplyActivity activity, ActrId peer) : ServiceReplyStreamCallback
    {
        private readonly Channel<DataChunk> chunks = Channel.CreateBounded<DataChunk>(new BoundedChannelOptions(32)
        {
            SingleReader = true,
            FullMode = BoundedChannelFullMode.Wait,
        });

        public ChannelReader<DataChunk> Reader => chunks.Reader;
        public bool Retired { get; private set; }

        public Task OnStream(DataChunk chunk, ActrId sender)
        {
            if (sender != peer)
                return Task.CompletedTask;
            lock (activity)
            {
                if (chunk.Payload.Length > 1_048_576 || !chunks.Writer.TryWrite(chunk))
                    chunks.Writer.TryComplete(new InvalidDataException("The Service reply stream exceeded the local receive limit."));
                else
                    Interlocked.Increment(ref activity.Version);
            }
            return Task.CompletedTask;
        }

        public Task OnHistoryFull()
        {
            chunks.Writer.TryComplete(new InvalidDataException("The Service reply stream has too many missing chunks."));
            return Task.CompletedTask;
        }

        public void Retire(Exception? error = null)
        {
            Retired = true;
            chunks.Writer.TryComplete(error);
        }
    }
}
#endif
