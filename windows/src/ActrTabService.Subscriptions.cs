#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
using System.Collections.Concurrent;
using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using System.Threading.Channels;
using uniffi.actr;

namespace Actrium.Windows;

internal sealed partial class ActrTabService
{
    private readonly ConcurrentDictionary<string, Func<CancellationToken, Task>> replySubscriptions = new();
    private readonly ConcurrentDictionary<string, HashSet<string>> eventSubscriptions = new();
    private HashSet<string> declaredEvents = [];
    private Func<string, object, Task>? publish;
    private Task? eventPump;
    private bool restartEventPumpOnExit;

    public void BindPublisher(Func<string, object, Task> publisher) => publish = publisher;

    private async Task<object?> HandleSubscriptionAsync(string method, JsonElement payload, CancellationToken cancellation)
    {
        var service = await ConnectAsync(cancellation).ConfigureAwait(false);
        if (method == "service.events.unsubscribe")
        {
            var subscription = payload.GetProperty("subscriptionId").GetString()!;
            eventSubscriptions.TryRemove(subscription, out _);
            if (replySubscriptions.TryRemove(subscription, out var release))
                await release(cancellation).ConfigureAwait(false);
            return null;
        }
        if (method == "service.stream.register")
        {
            var stream = payload.GetProperty("streamId").GetString()!;
            var reader = await service.RegisterReplyStreamAsync(stream, cancellation).ConfigureAwait(false);
            return SubscribeToReplies(stream, reader, token => service.UnregisterReplyStreamAsync(stream, reader, token));
        }

        var requested = payload.GetProperty("events").EnumerateArray().Select(item => item.GetString()!).ToHashSet();
        if (!requested.IsSubsetOf(declaredEvents))
            throw new InvalidOperationException("The signed Front does not declare the requested Service events.");
        return SubscribeToEvents(service.Events, requested);
    }

    internal string SubscribeToReplies(string stream, ChannelReader<DataChunk> reader, Func<CancellationToken, Task> release)
    {
        var id = Guid.NewGuid().ToString("N");
        replySubscriptions[id] = release;
        _ = PumpRepliesAsync(id, stream, reader);
        return id;
    }

    internal string SubscribeToEvents(ChannelReader<ServiceEventBridge> reader, HashSet<string> requested)
    {
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(closed, this);
            if (reader.Completion.IsCompleted)
                throw new InvalidOperationException("The Realm Service event channel is closed.", reader.Completion.Exception?.InnerException);
            if (eventSubscriptions.Count >= 64)
                throw new InvalidOperationException("The ACTR tab has too many Service event subscriptions.");
            var id = Guid.NewGuid().ToString("N");
            eventSubscriptions[id] = requested;
            if (eventPump is null)
                StartEventPump(reader);
            else
                restartEventPumpOnExit = true;
            return id;
        }
    }

    private void StartEventPump(ChannelReader<ServiceEventBridge> reader)
    {
        restartEventPumpOnExit = false;
        eventPump = Task.Run(() => PumpEventsAsync(reader));
    }

    private async Task PumpRepliesAsync(string id, string stream, ChannelReader<DataChunk> reader)
    {
        ulong lastSequence = 0;
        try
        {
            await foreach (var chunk in reader.ReadAllAsync(lifetime.Token).ConfigureAwait(false))
            {
                if (!replySubscriptions.ContainsKey(id) || publish is not { } dispatcher)
                    return;
                lastSequence = Math.Max(lastSequence, chunk.Sequence);
                await dispatcher("realmServiceEvent", new
                {
                    subscriptionId = id,
                    streamId = chunk.StreamId,
                    sequence = chunk.Sequence.ToString(CultureInfo.InvariantCulture),
                    payloadBase64 = Convert.ToBase64String(chunk.Payload),
                }).ConfigureAwait(false);
            }
        }
        catch (OperationCanceledException) when (lifetime.IsCancellationRequested)
        {
        }
        catch (Exception error) when (error is IOException or InvalidDataException or InvalidOperationException)
        {
            if (!replySubscriptions.TryRemove(id, out var release) || lifetime.IsCancellationRequested)
                return;

            // On peer loss, ActrRealmReplyStreams owns native cleanup and keeps failed unregisters for retry.
            var peerLost = error is ActrServicePeerLostException;
            if (!peerLost)
                await ReleaseFailedReplyAsync(release).ConfigureAwait(false);
            if (lifetime.IsCancellationRequested || publish is not { } dispatcher)
                return;
            var frame = new Dictionary<string, string>
            {
                ["subscriptionId"] = id, ["streamId"] = stream, ["sequence"] = "0",
                ["payloadBase64"] = "", ["error"] = error.Message,
            };
            if (peerLost)
            {
                frame["errorCode"] = ActrServicePeerLostException.Code;
                var nextSequence = lastSequence == ulong.MaxValue ? lastSequence : lastSequence + 1;
                frame["sequence"] = nextSequence.ToString(CultureInfo.InvariantCulture);
            }
            await dispatcher("realmServiceEvent", frame).ConfigureAwait(false);
        }
    }

    private async Task ReleaseFailedReplyAsync(Func<CancellationToken, Task> release)
    {
        try
        {
            await release(lifetime.Token).ConfigureAwait(false);
        }
        catch (Exception error) when (error is ActrException or OperationCanceledException or ObjectDisposedException)
        {
            if (!lifetime.IsCancellationRequested)
                Trace.TraceWarning("Could not release the failed Service reply stream: {0}", error.Message);
        }
    }

    private async Task PumpEventsAsync(ChannelReader<ServiceEventBridge> reader)
    {
        try
        {
            await foreach (var message in reader.ReadAllAsync(lifetime.Token).ConfigureAwait(false))
            {
                if (publish is not { } dispatcher)
                    continue;
                foreach (var (id, events) in eventSubscriptions)
                {
                    if (!events.Contains(message.Event))
                        continue;
                    await dispatcher("realmServiceEvent", new
                    {
                        subscriptionId = id,
                        @event = message.Event,
                        payloadBase64 = Convert.ToBase64String(message.Payload),
                    }).ConfigureAwait(false);
                }
            }
        }
        catch (Exception error) when (error is OperationCanceledException or IOException or InvalidOperationException)
        {
            // A later subscription can restart forwarding if the event channel is still open.
        }
        finally
        {
            lock (gate)
            {
                eventPump = null;
                // A subscription accepted while forwarding was active may already be waiting for events.
                if (restartEventPumpOnExit && !closed && !reader.Completion.IsCompleted)
                    StartEventPump(reader);
            }
        }
    }
}
#endif
