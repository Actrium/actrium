#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
namespace Actrium.Windows;

internal sealed partial class ActrTabService
{
    public Guid BindingId { get; } = Guid.NewGuid();
    public string RealmName => realm.Profile.realmName;

    public async Task<ActrDiscoverySnapshot> DiscoverAsync(Func<object, Task> publish, CancellationToken cancellation)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellation, lifetime.Token);
        deadline.CancelAfter(TimeSpan.FromSeconds(60));
        var token = deadline.Token;
        var profile = realm.Profile;
        var packages = profile.packages.Select(package => new ActrDiscoveryPackage(package.reference, package.actrType,
            package.dependencies.Select(dependency => new ActrDiscoveryDependency(dependency.alias, dependency.targetPackage)).ToArray()))
            .ToArray();
        var app = new ActrDiscoveryApp(profile.displayName, profile.providerId,
            profile.sequence.ToString(System.Globalization.CultureInfo.InvariantCulture), profile.verifier?.url);
        var snapshot = new ActrDiscoverySnapshot(RealmName, profile.frontPackage, profile.primaryPackage, packages, [], App: app);
        await publish(new { kind = "profile", snapshot }).ConfigureAwait(false);

        try
        {
            RequireCurrentTrust();
            var service = await ConnectAsync(token).ConfigureAwait(false);
            var connection = await service.ConfirmDiscoveryConnectionAsync(token).ConfigureAwait(false);
            await publish(new { kind = "connected", connection }).ConfigureAwait(false);
            var results = await ActrDiscoveryGraph.DiscoverInstancesAsync(packages, service.DiscoverProfileInstancesAsync,
                instances => publish(new { kind = "instances", instances }), token).ConfigureAwait(false);
            RequireCurrentTrust();
            await service.ConfirmDiscoveryConnectionAsync(token, connection).ConfigureAwait(false);
            return snapshot with { Connection = connection, Instances = results };
        }
        catch (OperationCanceledException) when (!cancellation.IsCancellationRequested && !lifetime.IsCancellationRequested)
        {
            throw new ActrDiscoveryException("discovery_timeout", "The ACTR discovery request timed out.");
        }
    }

    public async Task<ActrDiscoveryAssurance> ReviewAsync(ActrDiscoverySnapshot snapshot, CancellationToken cancellation)
    {
        RequireCurrentTrust();
        var service = await ConnectAsync(cancellation).ConfigureAwait(false);
        var result = await service.ReviewDiscoveryAsync(snapshot, cancellation).ConfigureAwait(false);
        RequireCurrentTrust();
        return result;
    }

    public async Task<ActrDiscoveryAssurance> DetailAsync(
        ActrDiscoverySnapshot snapshot, string actrId, string digest, CancellationToken cancellation)
    {
        RequireCurrentTrust();
        var service = await ConnectAsync(cancellation).ConfigureAwait(false);
        var result = await service.DiscoverEvidenceAsync(snapshot, actrId, digest, cancellation).ConfigureAwait(false);
        RequireCurrentTrust();
        return result;
    }

    private void RequireCurrentTrust()
    {
        if (!new ActrRealmFrontLoader(root).IsCurrent(realm, front))
            throw new ActrDiscoveryException("discovery_service_changed", "The Realm Profile or Publisher changed. Reopen the Realm Front.");
    }
}
#endif
