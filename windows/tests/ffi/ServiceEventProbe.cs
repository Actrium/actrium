#if ACTRIUM_RUNTIME_BINDINGS
using System.Text.Json;
using System.Threading.Channels;
using Actrium.Windows;
using uniffi.actr;

internal static class ServiceEventProbe
{
    public static async Task RunAsync(string root, DiscoveredRealm realm, VerifiedRealmFront front)
    {
        await using var tab = new ActrTabService(root, realm, front);
        var events = Channel.CreateUnbounded<ServiceEventBridge>();
        var received = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        tab.BindPublisher((kind, payload) =>
        {
            CoreProbe.Equal("realmServiceEvent", kind);
            var message = JsonSerializer.SerializeToElement(payload);
            received.TrySetResult(message.GetProperty("subscriptionId").GetString()!);
            return Task.CompletedTask;
        });

        var id = tab.SubscribeToEvents(events.Reader, ["fixture.changed"]);
        await events.Writer.WriteAsync(new ServiceEventBridge("fixture.changed", [1]));
        CoreProbe.Equal(id, await received.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        events.Writer.Complete();
        await events.Reader.Completion.WaitAsync(TimeSpan.FromSeconds(5));

        try
        {
            tab.SubscribeToEvents(events.Reader, ["fixture.changed"]);
        }
        catch (InvalidOperationException error) when (error.Message == "The Realm Service event channel is closed.")
        {
            Console.WriteLine("[ok] Service event resubscription reports a closed event channel");
            return;
        }
        throw new InvalidOperationException("A new subscription was accepted after its event channel closed.");
    }
}
#endif
