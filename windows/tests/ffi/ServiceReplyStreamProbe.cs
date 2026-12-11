#if ACTRIUM_RUNTIME_BINDINGS
using System.Text.Json;
using System.Threading.Channels;
using Actrium.Windows;
using uniffi.actr;

internal static class ServiceReplyStreamProbe
{
    private static readonly ActrId Peer = new("echo@realm.example", 1);
    private static readonly ActrId Replacement = Peer with { SerialNumber = 2 };

    public static async Task RunAsync()
    {
        await EndsRepliesWhenTheirPeerDisappearsAsync();
        await KeepsRepliesOpenWhileThePeerStillSendsAsync();
        await StopsCheckingWhenTheLastReplyClosesAsync();
        Console.WriteLine("[ok] Service reply streams detect peer loss and release only their own registrations");
    }

    public static async Task CheckGuestNotificationAsync(string root, DiscoveredRealm realm, VerifiedRealmFront front)
    {
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var token = deadline.Token;
        var fixture = new Fixture();
        await using var streams = fixture.Streams;
        await using var tab = new ActrTabService(root, realm, front);
        var deliveries = Channel.CreateUnbounded<JsonElement>();
        tab.BindPublisher((kind, payload) =>
        {
            CoreProbe.Equal("realmServiceEvent", kind);
            return deliveries.Writer.WriteAsync(JsonSerializer.SerializeToElement(payload), token).AsTask();
        });

        var reader = await streams.RegisterAsync("reply", token);
        var subscriptionId = tab.SubscribeToReplies("reply", reader, stop => streams.UnregisterAsync("reply", reader, stop));
        await fixture.DeliverAsync("reply");
        var chunk = await deliveries.Reader.ReadAsync(token);
        CoreProbe.Equal(subscriptionId, chunk.GetProperty("subscriptionId").GetString());
        CoreProbe.Equal("1", chunk.GetProperty("sequence").GetString());
        CoreProbe.Equal(false, chunk.TryGetProperty("error", out _));

        await fixture.CheckAsync(5, [], token);
        await fixture.CheckAsync(10, [], token);
        var failure = await deliveries.Reader.ReadAsync(token);
        CoreProbe.Equal(subscriptionId, failure.GetProperty("subscriptionId").GetString());
        CoreProbe.Equal("reply", failure.GetProperty("streamId").GetString());
        CoreProbe.Equal("2", failure.GetProperty("sequence").GetString());
        CoreProbe.Equal("realm_service_peer_lost", failure.GetProperty("errorCode").GetString());
        CoreProbe.Equal("", failure.GetProperty("payloadBase64").GetString());
        CoreProbe.Equal(false, deliveries.Reader.TryRead(out _));

        var localFailure = await streams.RegisterAsync("local_failure", token);
        var localId = tab.SubscribeToReplies("local_failure", localFailure,
            stop => streams.UnregisterAsync("local_failure", localFailure, stop));
        var check = await fixture.Checks.Reader.ReadAsync(token);
        await fixture.NativeStreams["local_failure"].OnHistoryFull();
        var localEvent = await deliveries.Reader.ReadAsync(token);
        CoreProbe.Equal(localId, localEvent.GetProperty("subscriptionId").GetString());
        CoreProbe.Equal(false, localEvent.TryGetProperty("errorCode", out _));
        CoreProbe.Equal(true, check.Stop.IsCancellationRequested);
        Console.WriteLine("[ok] a stalled reply sends its Guest one Service peer loss event");
    }

    public static async Task CheckPeerLossCleanupRetryAsync(string root, DiscoveredRealm realm, VerifiedRealmFront front)
    {
        const string streamId = "reply";
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var token = deadline.Token;
        var unregisterStarted = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var failUnregister = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var unregisterAttempts = 0;
        var fixture = new Fixture(async _ =>
        {
            if (++unregisterAttempts != 1)
                return;
            unregisterStarted.SetResult();
            await failUnregister.Task.WaitAsync(token);
            throw new ActrException.Unavailable("Simulated native reply unregister failure.");
        });
        await using var streams = fixture.Streams;
        await using var tab = new ActrTabService(root, realm, front);
        var deliveries = Channel.CreateUnbounded<JsonElement>();
        tab.BindPublisher((_, payload) => deliveries.Writer.WriteAsync(JsonSerializer.SerializeToElement(payload), token).AsTask());

        var first = await streams.RegisterAsync(streamId, token);
        var firstId = tab.SubscribeToReplies(streamId, first, stop => streams.UnregisterAsync(streamId, first, stop));
        await fixture.DeliverAsync(streamId);
        CoreProbe.Equal(firstId, (await deliveries.Reader.ReadAsync(token)).GetProperty("subscriptionId").GetString());
        await fixture.CheckAsync(5, [], token);
        await fixture.CheckAsync(10, [], token);
        await unregisterStarted.Task.WaitAsync(token);

        // The Guest observes the failure while the original native registration is still held.
        var failure = await deliveries.Reader.ReadAsync(token);
        CoreProbe.Equal(firstId, failure.GetProperty("subscriptionId").GetString());
        CoreProbe.Equal("realm_service_peer_lost", failure.GetProperty("errorCode").GetString());
        var registeringReplacement = streams.RegisterAsync(streamId, token);
        CoreProbe.Equal(false, registeringReplacement.IsCompleted);
        failUnregister.SetResult();

        var replacement = await registeringReplacement;
        CoreProbe.Equal(2, unregisterAttempts);
        var replacementId = tab.SubscribeToReplies(streamId, replacement,
            stop => streams.UnregisterAsync(streamId, replacement, stop));
        await fixture.DeliverAsync(streamId);
        var chunk = await deliveries.Reader.ReadAsync(token);
        CoreProbe.Equal(replacementId, chunk.GetProperty("subscriptionId").GetString());
        CoreProbe.Equal(false, chunk.TryGetProperty("error", out _));
        await streams.UnregisterAsync(streamId, replacement, token);
        Console.WriteLine("[ok] Service reply registration retries failed native cleanup after notifying the Guest");
    }

    private static async Task EndsRepliesWhenTheirPeerDisappearsAsync()
    {
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var token = deadline.Token;
        var fixture = new Fixture();
        await using var streams = fixture.Streams;
        var first = await streams.RegisterAsync("first", token);
        var second = await streams.RegisterAsync("second", token);
        await fixture.DeliverAsync("first");
        CoreProbe.Equal<ulong>(1, (await first.ReadAsync(token)).Sequence);

        await fixture.CheckAsync(5, [Replacement], token);
        await fixture.CheckAsync(10, null, token); // A signaling error resets the consecutive misses.
        await fixture.CheckAsync(20, [Replacement], token);
        await fixture.CheckAsync(30, [Peer, Replacement], token); // Both are advertised.
        await fixture.CheckAsync(30, [Replacement], token);
        await fixture.CheckAsync(30, Enumerable.Repeat(Replacement, 64).ToArray(), token);
        await fixture.CheckAsync(30, [Replacement], token);
        CoreProbe.Equal(false, first.Completion.IsCompleted);
        CoreProbe.Equal(false, second.Completion.IsCompleted);
        await fixture.CheckAsync(30, [Replacement], token);
        await ExpectPeerLostAsync(first, token);
        await ExpectPeerLostAsync(second, token);

        var next = await streams.RegisterAsync("first", token);
        await streams.UnregisterAsync("first", first, token); // A stale unsubscribe must leave the new stream alive.
        await fixture.DeliverAsync("first");
        CoreProbe.Equal<ulong>(1, (await next.ReadAsync(token)).Sequence);
        await streams.UnregisterAsync("first", next, token);
        CoreProbe.Equal(false, fixture.NativeStreams.ContainsKey("second"));
    }

    private static async Task KeepsRepliesOpenWhileThePeerStillSendsAsync()
    {
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var token = deadline.Token;
        var fixture = new Fixture();
        await using var streams = fixture.Streams;
        var reply = await streams.RegisterAsync("reply", token);

        await fixture.CheckAsync(5, [], token);
        var second = await fixture.Checks.Reader.ReadAsync(token);
        CoreProbe.Equal(TimeSpan.FromSeconds(10), second.Delay);
        await fixture.DeliverAsync("reply");
        CoreProbe.Equal<ulong>(1, (await reply.ReadAsync(token)).Sequence);
        fixture.CompleteCheck(second, []);

        var nextCheck = fixture.Checks.Reader.ReadAsync(token).AsTask();
        CoreProbe.Equal(false, await Task.WhenAny(nextCheck, reply.Completion) == reply.Completion);
        var third = await nextCheck;
        CoreProbe.Equal(TimeSpan.FromSeconds(20), third.Delay);
        CoreProbe.Equal(false, reply.Completion.IsCompleted);
        fixture.CompleteCheck(third, []);
        await ExpectPeerLostAsync(reply, token);
    }

    private static async Task StopsCheckingWhenTheLastReplyClosesAsync()
    {
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var token = deadline.Token;
        var fixture = new Fixture();
        await using var streams = fixture.Streams;
        var first = await streams.RegisterAsync("first", token);
        var second = await streams.RegisterAsync("second", token);
        var check = await fixture.Checks.Reader.ReadAsync(token);
        await streams.UnregisterAsync("first", first, token);
        CoreProbe.Equal(false, check.Stop.IsCancellationRequested);
        await streams.UnregisterAsync("second", second, token);
        CoreProbe.Equal(true, check.Stop.IsCancellationRequested);
        await second.Completion.WaitAsync(token);
    }

    private static async Task ExpectPeerLostAsync(ChannelReader<DataChunk> reader, CancellationToken token)
    {
        try
        {
            await reader.Completion.WaitAsync(token);
        }
        catch (ActrServicePeerLostException)
        {
            return;
        }
        throw new InvalidOperationException("The reply stream did not report Service peer loss.");
    }

    private sealed record Check(TimeSpan Delay, CancellationToken Stop, TaskCompletionSource Ready);

    private sealed class Fixture
    {
        private readonly Func<string, Task>? beforeUnregister;
        private ActrId[]? candidates;
        public Channel<Check> Checks { get; } = Channel.CreateUnbounded<Check>();
        public Dictionary<string, ServiceReplyStreamCallback> NativeStreams { get; } = new();
        public ActrRealmReplyStreams Streams { get; }

        public Fixture(Func<string, Task>? beforeUnregister = null)
        {
            this.beforeUnregister = beforeUnregister;
            Streams = new(Peer, RegisterAsync, UnregisterAsync, DiscoverAsync, WaitAsync);
        }

        private Task RegisterAsync(string streamId, ActrId peer, ServiceReplyStreamCallback callback)
        {
            CoreProbe.Equal(Peer, peer);
            NativeStreams.Add(streamId, callback);
            return Task.CompletedTask;
        }

        private async Task UnregisterAsync(string streamId)
        {
            if (beforeUnregister is not null)
                await beforeUnregister(streamId);
            CoreProbe.Equal(true, NativeStreams.Remove(streamId));
        }

        private Task<ActrId[]> DiscoverAsync(uint limit)
        {
            CoreProbe.Equal(64U, limit);
            return candidates is { } result
                ? Task.FromResult(result)
                : Task.FromException<ActrId[]>(new ActrException.Unavailable("Signaling is temporarily unavailable."));
        }

        private Task WaitAsync(TimeSpan delay, CancellationToken stop)
        {
            var ready = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            Checks.Writer.TryWrite(new Check(delay, stop, ready));
            return ready.Task.WaitAsync(stop);
        }

        public async Task CheckAsync(int delaySeconds, ActrId[]? result, CancellationToken token)
        {
            var check = await Checks.Reader.ReadAsync(token);
            CoreProbe.Equal(TimeSpan.FromSeconds(delaySeconds), check.Delay);
            CompleteCheck(check, result);
        }

        public void CompleteCheck(Check check, ActrId[]? result)
        {
            candidates = result;
            check.Ready.SetResult();
        }

        public Task DeliverAsync(string streamId) =>
            NativeStreams[streamId].OnStream(new DataChunk(streamId, 1, [42], [], 0), Peer);
    }
}
#endif
