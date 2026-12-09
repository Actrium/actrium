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

    private static async Task<T> FailsAsync<T>(Task action) where T : Exception
    {
        try { await action; }
        catch (T error) { return error; }
        throw new InvalidOperationException($"Expected {typeof(T).Name}.");
    }
}
#endif
