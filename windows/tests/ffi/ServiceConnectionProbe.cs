#if ACTR_RUNTIME_BINDINGS
using Actrium.Windows;
using uniffi.actr;

internal static class ServiceConnectionProbe
{
    private static readonly ActrId Peer = new("echo@realm.example", 1);
    private static readonly TimeSpan StartupTimeout = TimeSpan.FromSeconds(5);

    public static async Task RunAsync()
    {
        await UnavailableTransportFailsImmediatelyAsync();
        await DiscoveryAndPreparationRetryIndependentlyAsync();
        await DiscoveryTimeoutPreservesTheLastFailureAsync();
        await PreparationRetriesAreBoundedAsync();
        await DeadlineDoesNotCancelSharedConnectionAsync();
        await RpcUsesOnlyTheRemainingBudgetAsync();
        await RpcPreservesUncertainDeliveryAfterDeadlineAsync();
        await TransientDiscoveryFailuresRecoverAsync();
        await ReadyConnectionCanUseOneMillisecondAsync();
        await DiscoveryConnectionExpiresAfterPeerLossAsync();
        await DiscoveryRejectsRebindDuringAuthenticationAsync();
        Console.WriteLine("[ok] Windows Service discovery, transport errors, and RPC deadlines");
    }

    private static async Task UnavailableTransportFailsImmediatelyAsync()
    {
        var discoveries = 0;
        var attempts = 0;
        var cause = new ActrException.Unavailable("No usable RPC channel: WebRTC setup failed");
        var error = await FailsAsync<ActrException.Unavailable>(ActrRealmService.ConnectAsync(
            () => { discoveries++; return Task.FromResult(Peer); },
            _ => { attempts++; return Task.FromException(cause); },
            StartupTimeout, CancellationToken.None));
        CoreProbe.Equal(cause, error);
        CoreProbe.Equal(1, discoveries);
        CoreProbe.Equal(1, attempts);
    }

    private static async Task DiscoveryAndPreparationRetryIndependentlyAsync()
    {
        var discoveries = 0;
        var attempts = 0;
        var failures = new List<ActrException?>();
        var peer = await ActrRealmService.ConnectAsync(
            () => ++discoveries == 1
                ? Task.FromException<ActrId>(new ActrException.NotFound("Service not registered"))
                : Task.FromResult(Peer),
            target =>
            {
                CoreProbe.Equal(Peer, target);
                return ++attempts == 1 ? Task.FromException(new ActrException.TimedOut()) : Task.CompletedTask;
            },
            StartupTimeout, CancellationToken.None, failures.Add);
        CoreProbe.Equal(Peer, peer);
        CoreProbe.Equal(2, discoveries);
        CoreProbe.Equal(2, attempts);
        CoreProbe.Equal(4, failures.Count);
        CoreProbe.Equal(true, failures[0] is ActrException.NotFound);
        CoreProbe.Equal<ActrException?>(null, failures[1]);
        CoreProbe.Equal(true, failures[2] is ActrException.TimedOut);
        CoreProbe.Equal<ActrException?>(null, failures[3]);
    }

    private static async Task DiscoveryTimeoutPreservesTheLastFailureAsync()
    {
        var cause = new ActrException.NotFound("Service not registered");
        var error = await FailsAsync<TimeoutException>(ActrRealmService.ConnectAsync(
            () => Task.FromException<ActrId>(cause),
            _ => throw new InvalidOperationException("Cannot prepare a peer that was not discovered."),
            TimeSpan.FromMilliseconds(100), CancellationToken.None));
        CoreProbe.Equal<Exception?>(cause, error.InnerException);
        CoreProbe.Equal(true, error.Message.Contains("Service not registered", StringComparison.Ordinal));
    }

    private static async Task PreparationRetriesAreBoundedAsync()
    {
        var attempts = 0;
        var last = new ActrException.TimedOut();
        var error = await FailsAsync<ActrException.TimedOut>(ActrRealmService.ConnectAsync(
            () => Task.FromResult(Peer),
            _ => Task.FromException(++attempts == 1 ? new ActrException.TimedOut() : last),
            StartupTimeout, CancellationToken.None));
        CoreProbe.Equal(last, error);
        CoreProbe.Equal(2, attempts);
    }

    private static async Task DeadlineDoesNotCancelSharedConnectionAsync()
    {
        var cause = new ActrException.NotFound("Service not registered");
        var startup = new TaskCompletionSource<int>(TaskCreationOptions.RunContinuationsAsynchronously);
        using var shortCall = new ActrServiceCallDeadline(20, CancellationToken.None);
        using var longCall = new ActrServiceCallDeadline(5_000, CancellationToken.None);
        var longerWait = longCall.WaitForConnectionAsync(startup.Task, () => cause);
        var error = await FailsAsync<TimeoutException>(shortCall.WaitForConnectionAsync(startup.Task, () => cause));
        CoreProbe.Equal<Exception?>(cause, error.InnerException);
        CoreProbe.Equal(true, error.Message.Contains("Service not registered", StringComparison.Ordinal));
        CoreProbe.Equal(false, startup.Task.IsCompleted);
        await FailsAsync<TimeoutException>(shortCall.CallAsync((_, _) =>
            throw new InvalidOperationException("An expired request must not send an RPC.")));
        startup.SetResult(42);
        CoreProbe.Equal(42, await longerWait);
    }

    private static async Task RpcUsesOnlyTheRemainingBudgetAsync()
    {
        using var call = new ActrServiceCallDeadline(1_000, CancellationToken.None);
        var startup = new TaskCompletionSource<ActrId>(TaskCreationOptions.RunContinuationsAsynchronously);
        var pending = call.WaitForConnectionAsync(startup.Task, () => null);
        await Task.Delay(25);
        startup.SetResult(Peer);
        _ = await pending;
        var reply = await call.CallAsync((remainingMs, _) =>
        {
            CoreProbe.Equal(true, remainingMs is > 0 and < 1_000);
            return Task.FromResult(new byte[] { 7 });
        });
        CoreProbe.Equal((byte)7, reply.Single());
    }

    private static async Task RpcPreservesUncertainDeliveryAfterDeadlineAsync()
    {
        var cause = new ActrException.DeliveryUncertain("test-request", "transport submission may have started");
        using var caller = new CancellationTokenSource();
        using var call = new ActrServiceCallDeadline(50, caller.Token);
        var sendToken = CancellationToken.None;
        var error = await FailsAsync<ActrException.DeliveryUncertain>(call.CallAsync(async (_, token) =>
        {
            sendToken = token;
            await Task.Delay(100);
            throw cause;
        }));
        CoreProbe.Equal(cause, error);
        CoreProbe.Equal(caller.Token, sendToken);
    }

    private static async Task TransientDiscoveryFailuresRecoverAsync()
    {
        var failures = new Queue<ActrException>([
            new ActrException.Unavailable("Signaling client is not connected."),
            new ActrException.ConnectionNotReady(new ConnectionNotReadyInfo(null)),
            new ActrException.TimedOut(),
        ]);
        var preparations = 0;
        var peer = await ActrRealmService.ConnectAsync(
            () => failures.TryDequeue(out var error) ? Task.FromException<ActrId>(error) : Task.FromResult(Peer),
            _ => { preparations++; return Task.CompletedTask; },
            StartupTimeout, CancellationToken.None);
        CoreProbe.Equal(Peer, peer);
        CoreProbe.Equal(0, failures.Count);
        CoreProbe.Equal(1, preparations);
    }

    private static async Task ReadyConnectionCanUseOneMillisecondAsync()
    {
        var ready = Task.FromResult(Peer);
        var sent = 0;
        for (var attempt = 0; attempt < 100; attempt++)
        {
            using var call = new ActrServiceCallDeadline(1, CancellationToken.None);
            try
            {
                await call.WaitForConnectionAsync(ready, () => null);
                await call.CallAsync((remainingMs, _) =>
                {
                    CoreProbe.Equal(1L, remainingMs);
                    sent++;
                    return Task.FromResult(Array.Empty<byte>());
                });
            }
            catch (TimeoutException)
            {
                // A slow iteration can genuinely consume its entire budget.
            }
        }
        CoreProbe.Equal(true, sent > 0);
    }

    private static async Task DiscoveryConnectionExpiresAfterPeerLossAsync()
    {
        var connection = new ActrDiscoveryConnection("front", "service", "rpc");
        var offline = false;
        var cause = new ActrException.Unavailable("Peer RPC transport is unavailable.");
        Task Prepare() => offline ? Task.FromException(cause) : Task.CompletedTask;

        var confirmed = await ActrRealmService.ConfirmDiscoveryConnectionAsync(
            () => connection, Prepare, null, CancellationToken.None);
        CoreProbe.Equal(connection, confirmed);

        offline = true;
        var error = await FailsAsync<ActrDiscoveryException>(ActrRealmService.ConfirmDiscoveryConnectionAsync(
            () => connection, Prepare, confirmed, CancellationToken.None));
        CoreProbe.Equal("discovery_service_changed", error.Code);
        CoreProbe.Equal<Exception?>(cause, error.InnerException);
        Console.WriteLine("[ok] Discovery invalidates the connection after peer loss even when both Actr IDs stay the same");
    }

    private static async Task DiscoveryRejectsRebindDuringAuthenticationAsync()
    {
        var connection = new ActrDiscoveryConnection("front", "service", "rpc");
        var error = await FailsAsync<ActrDiscoveryException>(ActrRealmService.ConfirmDiscoveryConnectionAsync(
            () => connection,
            () =>
            {
                connection = connection with { FrontId = "replacement-front" };
                return Task.CompletedTask;
            },
            null, CancellationToken.None));
        CoreProbe.Equal("discovery_service_changed", error.Code);
    }

    private static async Task<T> FailsAsync<T>(Task action) where T : Exception
    {
        try { await action; }
        catch (T error) { return error; }
        throw new InvalidOperationException($"Expected {typeof(T).Name}.");
    }
}
#endif
