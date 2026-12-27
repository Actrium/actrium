using System.Diagnostics;
using Actrium.Windows;

const string childMode = "ACTRIUM_TEST_PIPE_CHILD";
if (Environment.GetEnvironmentVariable(childMode) == "1")
{
    await ServeAsync();
    return;
}

Environment.SetEnvironmentVariable(childMode, "1");
Environment.SetEnvironmentVariable("ACTRIUM_WINDOWS_RNW_HELPER", Environment.ProcessPath);
var pool = new ActrRendererPool();
var failures = new List<Exception>();
foreach (var test in new Func<Task>[] { ColdStartAsync, CloseOneAsync, CancelMidFrameAsync, BlockedWriterAsync, LastReleaseAsync })
{
    try
    {
        await test().WaitAsync(TimeSpan.FromSeconds(25));
    }
    catch (Exception error)
    {
        failures.Add(error);
    }
}
if (failures.Count != 0)
    throw new AggregateException(failures);
Console.WriteLine("Renderer pipe and lifetime checks passed.");

ActrRendererView Rent(string group) =>
    pool.Rent(group, "test", Guid.NewGuid(), 1, (_, _) => Task.FromResult<object?>(null));

async Task ColdStartAsync()
{
    Environment.SetEnvironmentVariable("ACTRIUM_TEST_SLOW_START", "1");
    await using var view = Rent("cold");
    Environment.SetEnvironmentVariable("ACTRIUM_TEST_SLOW_START", null);
    using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(15));
    if (!(await view.SendAsync("open", new string('x', 256 * 1024), deadline.Token)).GetBoolean())
        throw new InvalidOperationException("The initial Guest frame failed during renderer startup.");
}

async Task CloseOneAsync()
{
    var closing = Rent("shared");
    await using var peer = Rent("shared");
    if (closing.ProcessId != peer.ProcessId)
        throw new InvalidOperationException("Expected a shared process.");
    await closing.SendAsync("delayClose", true);
    await closing.DisposeAsync();
    await using var fresh = Rent("shared");
    if (fresh.ProcessId == peer.ProcessId)
        throw new InvalidOperationException("New views reused a renderer with an unconfirmed close.");
    if (!(await peer.SendAsync("ping", true)).GetBoolean())
        throw new InvalidOperationException("A late close reply affected a sibling.");
}

async Task CancelMidFrameAsync()
{
    await using var view = Rent("slow");
    await view.SendAsync("pause", true);
    using var deadline = new CancellationTokenSource(TimeSpan.FromMilliseconds(250));
    try
    {
        await view.SendAsync("large", new string('x', 1024 * 1024), deadline.Token);
        throw new InvalidOperationException("The command did not honor caller cancellation.");
    }
    catch (OperationCanceledException) when (deadline.IsCancellationRequested) { }
    if (!(await view.SendAsync("ping", true)).GetBoolean())
        throw new InvalidOperationException("A cancelled caller corrupted the next frame.");
}

async Task BlockedWriterAsync()
{
    await using var view = Rent("blocked");
    await view.SendAsync("stall", true);
    using var deadline = new CancellationTokenSource(TimeSpan.FromMilliseconds(350));
    try
    {
        await view.SendAsync("large", new string('x', 1024 * 1024), deadline.Token)
            .WaitAsync(TimeSpan.FromSeconds(2));
        throw new InvalidOperationException("The blocked write completed.");
    }
    catch (OperationCanceledException) when (deadline.IsCancellationRequested) { }
    await view.Stopped.WaitAsync(TimeSpan.FromSeconds(8));
}

async Task LastReleaseAsync()
{
    for (var i = 0; i < 12; i++)
    {
        var view = Rent("last");
        using var child = Process.GetProcessById(view.ProcessId);
        await view.SendAsync("ping", true);
        await view.DisposeAsync();
        await view.Stopped.WaitAsync(TimeSpan.FromSeconds(3));
        await child.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(3));
    }
}

static async Task ServeAsync()
{
    if (Environment.GetEnvironmentVariable("ACTRIUM_TEST_SLOW_START") == "1")
        await Task.Delay(TimeSpan.FromSeconds(6));
    using var input = Console.OpenStandardInput();
    using var output = Console.OpenStandardOutput();
    var delayClose = false;
    while (await ActrRendererProtocol.ReadAsync(input) is { } message)
    {
        using var frame = message;
        var root = frame.RootElement;
        var type = root.GetProperty("type").GetString();
        if (type == "delayClose")
            delayClose = true;
        if (type == "close" && delayClose)
        {
            delayClose = false;
            await Task.Delay(2400);
        }
        await ActrRendererProtocol.WriteAsync(output, new { type = "reply", id = root.GetProperty("id"), result = true });
        if (type == "pause")
            await Task.Delay(800);
        if (type == "stall")
            await Task.Delay(TimeSpan.FromSeconds(15));
    }
}
