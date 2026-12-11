#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
using System.Diagnostics;

namespace Actrium.Windows;

internal sealed class ActrServiceCallDeadline : IDisposable
{
    private readonly long startedAt = Stopwatch.GetTimestamp();
    private readonly long timeoutMs;
    private readonly CancellationToken cancellation;
    private readonly CancellationTokenSource connectionDeadline;

    public ActrServiceCallDeadline(long timeoutMs, CancellationToken cancellation)
    {
        if (!ActrRealmServicePlan.IsValidCallTimeout(timeoutMs))
            throw new InvalidDataException("The Service call timeout is outside the allowed range.");
        cancellation.ThrowIfCancellationRequested();
        this.timeoutMs = timeoutMs;
        this.cancellation = cancellation;
        connectionDeadline = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        connectionDeadline.CancelAfter(TimeSpan.FromMilliseconds(timeoutMs));
    }

    public async Task<T> WaitForConnectionAsync<T>(Task<T> startup, Func<Exception?> lastFailure)
    {
        try
        {
            // Only this caller stops waiting. The tab still owns the startup.
            var connection = await startup.WaitAsync(connectionDeadline.Token).ConfigureAwait(false);
            connectionDeadline.Token.ThrowIfCancellationRequested();
            return connection;
        }
        catch (OperationCanceledException error) when (connectionDeadline.IsCancellationRequested && !cancellation.IsCancellationRequested)
        {
            var cause = lastFailure();
            var message = $"The Realm's selected Service did not become ready within {timeoutMs} ms.";
            throw cause is null
                ? new TimeoutException(message, error)
                : new TimeoutException($"{message} {cause.Message}", cause);
        }
    }

    public async Task<byte[]> CallAsync(Func<long, CancellationToken, Task<byte[]>> send)
    {
        cancellation.ThrowIfCancellationRequested();
        connectionDeadline.CancelAfter(Timeout.Infinite);
        var remainingMs = timeoutMs - Stopwatch.GetElapsedTime(startedAt).TotalMilliseconds;
        if (remainingMs <= 0)
            throw new TimeoutException($"Service call timed out after {timeoutMs} ms");

        // The native RPC deadline can distinguish a pre-send timeout from
        // uncertain delivery. Only caller or tab cancellation can stop this wait.
        return await send((long)Math.Ceiling(remainingMs), cancellation).ConfigureAwait(false);
    }

    public void Dispose() => connectionDeadline.Dispose();
}
#endif
