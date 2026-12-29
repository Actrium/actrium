using System.Diagnostics;

namespace Actrium.Windows;

// Owned by the installed tab session. The timer and publication stay on the UI thread.
internal sealed class ActrBadgeMonitor : IDisposable
{
    private readonly Func<CancellationToken, Task<(ActrDiscoveryConnection, ActrDiscoveryAssurance)>> query;
    private readonly Action changed;
    private readonly SynchronizationContext ui;
    private readonly Func<Action, CancellationToken, Task<IDisposable?>>? watch;
    private IDisposable? subscription;
    private readonly IActrDiscoverySource? source;
    private bool watching;
    private bool invalidated;
    private readonly CancellationTokenSource lifetime = new();
    private readonly System.Windows.Forms.Timer timer = new();
    private ActrBadge verdict;
    private bool running;
    private bool stopped;
    private long nextQuery;

    public BrowserTabSecurityState State { get; private set; }

    public ActrBadgeMonitor(Func<CancellationToken, Task<(ActrDiscoveryConnection, ActrDiscoveryAssurance)>> query,
        Action changed, Func<Action, CancellationToken, Task<IDisposable?>>? watch = null,
        IActrDiscoverySource? source = null)
    {
        ui = SynchronizationContext.Current ?? throw new InvalidOperationException("A tab badge requires the UI thread.");
        this.watch = watch;
        this.source = source;
        if (source is not null) source.TopologyChanged += Invalidate;
        this.query = query;
        this.changed = changed;
        timer.Tick += (_, _) => Schedule();
    }

    public void Refresh()
    {
        if (running || stopped) return;
        running = true;
        nextQuery = Environment.TickCount64 + 10_000;
        _ = RefreshAsync(lifetime.Token);
    }

    private void Invalidate() => ui.Post(_ =>
    {
        if (stopped) return;
        invalidated = running;
        verdict = default;
        nextQuery = 0;
        Schedule();
    }, null);

    private async Task RefreshAsync(CancellationToken token)
    {
        try
        {
            var (pair, report) = await Task.Run(() => query(token), token);
            if (token.IsCancellationRequested) return;
            if (!watching && watch is not null)
            {
                var observer = await watch(Invalidate, token);
                if (token.IsCancellationRequested)
                {
                    observer?.Dispose();
                    return;
                }
                subscription = observer;
                watching = true;
            }
            verdict = ActrBadge.Parse(pair, report.ValueJson, report.BadgeDependencies, report.Complete, report.ServiceActive);
            if (report.UnavailableCode == "VERIFIER_NOT_CONFIGURED")
                nextQuery = long.MaxValue;
        }
        catch (OperationCanceledException) when (token.IsCancellationRequested)
        {
            return;
        }
        catch (Exception error)
        {
            if (token.IsCancellationRequested) return;
            Trace.TraceWarning("Tab assurance failed ({0}).", error.GetType().Name);
            verdict = default;
            // A bad report invalidates one round. Invalid service setup or a changed
            // trust binding requires a new session before polling can continue.
            nextQuery = error is InvalidDataException or ActrDiscoveryException
                ? long.MaxValue : Environment.TickCount64 + 10_000;
        }
        running = false;
        if (invalidated)
        {
            invalidated = false;
            verdict = default;
            nextQuery = 0;
        }
        Schedule();
    }

    private void Schedule()
    {
        timer.Stop();
        var now = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        var current = verdict.At(now);
        if (current != State)
        {
            State = current;
            changed();
        }
        if (stopped) return;
        if (!running && nextQuery <= Environment.TickCount64)
            Refresh();
        var expiry = verdict.NextExpiry(now);
        var delay = running || nextQuery == long.MaxValue ? long.MaxValue : nextQuery - Environment.TickCount64;
        if (expiry != long.MaxValue) delay = Math.Min(delay, expiry - now);
        if (delay == long.MaxValue) return;
        timer.Interval = (int)Math.Clamp(delay, 1, int.MaxValue);
        timer.Start();
    }

    public void Dispose()
    {
        if (stopped) return;
        stopped = true;
        if (source is not null) source.TopologyChanged -= Invalidate;
        timer.Dispose();
        subscription?.Dispose();
        lifetime.Cancel();
        lifetime.Dispose();
    }
}
