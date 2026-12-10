#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
using System.Threading.Channels;
using uniffi.actr;

namespace Actrium.Windows;

internal sealed partial class ActrRealmService
{
    private readonly SemaphoreSlim uploadSlots = new(8, 8);

    public async Task<ChannelReader<DataChunk>> RegisterReplyStreamAsync(string streamId, CancellationToken cancellation = default)
    {
        plan.ValidateReplyStream(streamId);
        using var linked = LinkOperation(cancellation);
        return await replyStreams.RegisterAsync(streamId, linked.Token).ConfigureAwait(false);
    }

    public async Task UnregisterReplyStreamAsync(string streamId, ChannelReader<DataChunk> reader,
        CancellationToken cancellation = default)
    {
        using var linked = LinkOperation(cancellation);
        await replyStreams.UnregisterAsync(streamId, reader, linked.Token).ConfigureAwait(false);
    }

    public async Task<ActrRealmUpload> OpenUploadAsync(string route, byte[] payload, long timeoutMs, CancellationToken cancellation = default)
    {
        if (!plan.UploadsAllowed)
            throw new InvalidDataException("The verified Front does not declare Service uploads.");
        using var linked = LinkOperation(cancellation);
        if (!uploadSlots.Wait(0, linked.Token))
            throw new InvalidDataException("The tab has too many active Service uploads.");
        try
        {
            var reply = await CallAsync(route, payload, timeoutMs, linked.Token).ConfigureAwait(false);
            return new ActrRealmUpload(this, reply, LinkOperation(CancellationToken.None), uploadSlots);
        }
        catch
        {
            uploadSlots.Release();
            throw;
        }
    }

    internal async Task SendUploadAsync(string streamId, long length, bool referenced, int chunkBytes, long timeoutMs,
        Func<long, int, CancellationToken, Task<byte[]>> read, CancellationToken cancellation)
    {
        plan.ValidateUpload(streamId, length, chunkBytes, timeoutMs, referenced);
        using var linked = LinkOperation(cancellation);
        linked.CancelAfter(TimeSpan.FromMilliseconds(timeoutMs));
        ulong sequence = 1;
        for (long offset = 0; offset < length; offset += chunkBytes, sequence++)
        {
            linked.Token.ThrowIfCancellationRequested();
            var bytes = await read(offset, (int)Math.Min(chunkBytes, length - offset), linked.Token).ConfigureAwait(false);
            linked.Token.ThrowIfCancellationRequested();
            var chunk = new DataChunk(streamId, sequence, bytes, [], DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
            await reference.SendDataChunk(target, chunk, PayloadType.StreamReliable).WaitAsync(linked.Token).ConfigureAwait(false);
        }
        linked.Token.ThrowIfCancellationRequested();
    }
}

internal interface IActrRealmUpload : IDisposable
{
    ReadOnlyMemory<byte> InitialReply { get; }
    Task SendAsync(string streamId, byte[] payload, int chunkBytes, long timeoutMs, CancellationToken cancellation);
    Task SendAsync(string streamId, ActrFileReferences.Lease file, int chunkBytes, long timeoutMs, CancellationToken cancellation);
    Task<byte[]> CallAsync(string route, byte[] payload, long timeoutMs, CancellationToken cancellation);
}

internal sealed class ActrRealmUpload : IActrRealmUpload
{
    private readonly ActrRealmService service;
    private readonly CancellationTokenSource lifetime;
    private readonly object gate = new();
    private bool busy;
    private bool closed;
    private bool submitted;

    public ActrRealmUpload(ActrRealmService service, byte[] reply, CancellationTokenSource lifetime, SemaphoreSlim slots)
    {
        this.service = service;
        this.lifetime = lifetime;
        InitialReply = reply;
        lifetime.Token.Register(static state => ((SemaphoreSlim)state!).Release(), slots);
        lifetime.CancelAfter(TimeSpan.FromMinutes(5));
    }

    public ReadOnlyMemory<byte> InitialReply { get; }

    public Task SendAsync(string streamId, byte[] payload, int chunkBytes, long timeoutMs, CancellationToken cancellation) =>
        SendAsync(streamId, payload.LongLength, false, chunkBytes, timeoutMs,
            (offset, count, _) => Task.FromResult(payload.AsSpan((int)offset, count).ToArray()), cancellation);

    public Task SendAsync(string streamId, ActrFileReferences.Lease file, int chunkBytes, long timeoutMs, CancellationToken cancellation) =>
        SendAsync(streamId, file.Size, true, chunkBytes, timeoutMs, file.ReadAsync, cancellation);

    private async Task SendAsync(string streamId, long length, bool referenced, int chunkBytes, long timeoutMs,
        Func<long, int, CancellationToken, Task<byte[]>> read, CancellationToken cancellation)
    {
        using var call = Begin(cancellation, sending: true);
        try
        {
            await service.SendUploadAsync(streamId, length, referenced, chunkBytes, timeoutMs, read, call.Token)
                .ConfigureAwait(false);
        }
        finally
        {
            Release();
        }
    }

    public async Task<byte[]> CallAsync(string route, byte[] payload, long timeoutMs, CancellationToken cancellation = default)
    {
        using var call = Begin(cancellation);
        try
        {
            return await service.CallAsync(route, payload, timeoutMs, call.Token).ConfigureAwait(false);
        }
        finally
        {
            Release();
        }
    }

    private CancellationTokenSource Begin(CancellationToken cancellation, bool sending = false)
    {
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(closed, this);
            lifetime.Token.ThrowIfCancellationRequested();
            if (busy)
                throw new InvalidOperationException("The Service upload already has a pending operation.");
            if (sending && submitted)
                throw new InvalidOperationException("A file send was already attempted. Start a new Service upload.");
            var linked = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token, cancellation);
            busy = true;
            submitted |= sending;
            return linked;
        }
    }

    private void Release()
    {
        lock (gate)
        {
            busy = false;
        }
    }

    public void Dispose()
    {
        lock (gate)
        {
            if (closed)
                return;
            closed = true;
            lifetime.Cancel();
            lifetime.Dispose();
        }
    }
}
#endif
