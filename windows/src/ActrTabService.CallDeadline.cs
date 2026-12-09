#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
using System.Diagnostics;

namespace Actrium.Windows;

internal sealed class ActrServiceCallDeadline : IDisposable
{
    private readonly long startedAt = Stopwatch.GetTimestamp();
    private readonly long timeoutMs;
    private readonly CancellationToken cancellation;
    private readonly CancellationTokenSource deadline;

    public ActrServiceCallDeadline(long timeoutMs, CancellationToken cancellation)
    {
        if (!ActrRealmServicePlan.IsValidCallTimeout(timeoutMs))
            throw new InvalidDataException("The Service call timeout is outside the allowed range.");
        cancellation.ThrowIfCancellationRequested();
        this.timeoutMs = timeoutMs;
        this.cancellation = cancellation;
        deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        deadline.CancelAfter(TimeSpan.FromMilliseconds(timeoutMs));
    }

    public async Task<T> WaitForConnectionAsync<T>(Task<T> startup, Func<Exception?> lastFailure)
    {
        try
        {
            // Only this caller stops waiting. The tab still owns the startup.
            var connection = await startup.WaitAsync(deadline.Token).ConfigureAwait(false);
            deadline.Token.ThrowIfCancellationRequested();
            return connection;
        }
        catch (OperationCanceledException error) when (deadline.IsCancellationRequested && !cancellation.IsCancellationRequested)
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
        var message = $"Service call timed out after {timeoutMs} ms";
        try
        {
            deadline.Token.ThrowIfCancellationRequested();
            var remainingMs = (long)Math.Floor(timeoutMs - Stopwatch.GetElapsedTime(startedAt).TotalMilliseconds);
            if (remainingMs <= 0)
                throw new TimeoutException(message);
            return await send(remainingMs, deadline.Token).WaitAsync(deadline.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException error) when (deadline.IsCancellationRequested && !cancellation.IsCancellationRequested)
        {
            throw new TimeoutException(message, error);
        }
    }

    public void Dispose() => deadline.Dispose();
}
#endif
