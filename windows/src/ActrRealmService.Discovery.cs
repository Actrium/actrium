#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
using uniffi.actr;
using Core = uniffi.actrium_core.ActriumCoreMethods;

namespace Actrium.Windows;

internal sealed partial class ActrRealmService
{
    // Signaling caps the candidate response at this size.
    private const uint DiscoveryCandidateLimit = 64;

    internal async Task<IDisposable?> WatchReconnectAsync(Action refresh) =>
        await reference.SubscribeRtcPeerStatus(target, new DiscoveryPeer(refresh)).ConfigureAwait(false);

    private sealed class DiscoveryPeer(Action refresh) : RtcPeerStateListener
    {
        private WebRtcPeerStateBridge? previous;

        public Task OnState(WebRtcPeerStateBridge state)
        {
            var last = previous;
            previous = state;
            // Ignore the initial replay and changes to ICE path statistics.
            if (last is not null && state.Sendable && (!last.Sendable || state.PcGeneration != last.PcGeneration))
                refresh();
            return Task.CompletedTask;
        }
    }

    private ActrDiscoveryConnection DiscoveryConnection()
    {
        lifetime.Token.ThrowIfCancellationRequested();
        return new ActrDiscoveryConnection(RenderDiscoveryId(reference.ActrId()), RenderDiscoveryId(target), "rpc");
    }

    internal Task<ActrDiscoveryConnection> ConfirmDiscoveryConnectionAsync(
        CancellationToken cancellation, ActrDiscoveryConnection? expected = null) =>
        ConfirmDiscoveryConnectionAsync(DiscoveryConnection, () => reference.PreparePeerRpc(target, 5_000), expected, cancellation);

    internal static async Task<ActrDiscoveryConnection> ConfirmDiscoveryConnectionAsync(
        Func<ActrDiscoveryConnection> readConnection, Func<Task> prepareRpc,
        ActrDiscoveryConnection? expected, CancellationToken cancellation)
    {
        cancellation.ThrowIfCancellationRequested();
        var connection = readConnection();
        if (expected is not null && connection != expected)
            throw DiscoveryConnectionChanged();
        try
        {
            await prepareRpc().WaitAsync(cancellation).ConfigureAwait(false);
        }
        catch (ActrException error)
        {
            cancellation.ThrowIfCancellationRequested();
            throw DiscoveryConnectionChanged(error);
        }
        cancellation.ThrowIfCancellationRequested();
        if (readConnection() != connection)
            throw DiscoveryConnectionChanged();
        return connection;
    }

    internal async Task<ActrDiscoveryInstances> DiscoverProfileInstancesAsync(string actrType, CancellationToken cancellation)
    {
        var parts = Core.ParseActrType(actrType);
        var type = new ActrType(parts.publisher, parts.name, parts.version);
        var profile = plan.Realm.Profile;
        var direct = profile.packages.Single(p => p.reference == profile.frontPackage)
            .dependencies.Select(d => d.targetPackage).ToHashSet(StringComparer.Ordinal);
        direct.Add(profile.frontPackage);
        direct.Add(profile.primaryPackage);
        var managed = profile.verifier is not null &&
            profile.packages.Any(p => p.actrType == actrType && !direct.Contains(p.reference));
        try
        {
            ActrId[] candidates;
            if (managed)
            {
                try
                {
                    candidates = await reference.DiscoverProfileBinding(target, type)
                        .WaitAsync(cancellation).ConfigureAwait(false);
                }
                catch (ActrException.NotImplemented)
                {
                    // Only an explicit non-ASP response permits ordinary ACL discovery.
                    cancellation.ThrowIfCancellationRequested();
                    managed = false;
                    candidates = await reference.DiscoverProfileCandidates(type, DiscoveryCandidateLimit)
                        .WaitAsync(cancellation).ConfigureAwait(false);
                }
            }
            else
            {
                candidates = await reference.DiscoverProfileCandidates(type, DiscoveryCandidateLimit)
                    .WaitAsync(cancellation).ConfigureAwait(false);
            }
            var ids = candidates.Where(candidate => candidate.Realm == plan.Realm.Profile.realmName)
                .Select(RenderDiscoveryId).Distinct(StringComparer.Ordinal).Order(StringComparer.Ordinal).ToArray();
            return new ActrDiscoveryInstances(actrType, ids, LimitReached: candidates.Length >= DiscoveryCandidateLimit,
                ManagedBinding: managed);
        }
        catch (ActrException.NotFound)
        {
            cancellation.ThrowIfCancellationRequested();
            return new ActrDiscoveryInstances(actrType, [], ManagedBinding: managed);
        }
        catch (ActrException error)
        {
            cancellation.ThrowIfCancellationRequested();
            var message = !managed ? error.Message : error is ActrException.PermissionDenied
                ? "Managed binding inspection denied" : "Managed binding lookup unavailable";
            return new ActrDiscoveryInstances(actrType, [], ErrorMessage: message, ManagedBinding: managed);
        }
    }

    internal async Task<ActrDiscoveryAssurance> ReviewDiscoveryAsync(ActrDiscoverySnapshot snapshot, CancellationToken cancellation)
    {
        var connection = snapshot.Connection ?? throw DiscoveryConnectionChanged();
        await ConfirmDiscoveryConnectionAsync(cancellation, connection).ConfigureAwait(false);
        var candidates = snapshot.Instances.SelectMany(instances => instances.ActrIds).Distinct(StringComparer.Ordinal).ToArray();
        var result = await QueryAssuranceAsync(connection, candidates, cancellation).ConfigureAwait(false);
        await ConfirmDiscoveryConnectionAsync(cancellation, connection).ConfigureAwait(false);
        return result;
    }

    private async Task<ActrDiscoveryAssurance> QueryAssuranceAsync(
        ActrDiscoveryConnection connection, string[] candidates, CancellationToken cancellation)
    {
        var result = await reference.GetApplicationAssurance(connection.FrontId, connection.ServiceId, candidates)
            .WaitAsync(cancellation).ConfigureAwait(false);
        return new ActrDiscoveryAssurance(result.ValueJson, result.UnavailableCode);
    }

    // Never prepare or retarget a peer for a badge refresh.
    internal async Task<(ActrDiscoveryConnection, ActrDiscoveryAssurance)> BadgeAsync(
        ActrDiscoveryInstances[] instances, bool unambiguous, CancellationToken cancellation)
    {
        var pair = DiscoveryConnection();
        var ids = instances.SelectMany(item => item.ActrIds).Distinct(StringComparer.Ordinal).ToArray();
        var complete = unambiguous && instances.All(item => !item.LimitReached && item.ErrorMessage is null &&
            item.ActrIds.Any(id => id != pair.FrontId && id != pair.ServiceId));
        var result = await QueryAssuranceAsync(pair, ids, cancellation).ConfigureAwait(false);
        if (pair != DiscoveryConnection()) throw DiscoveryConnectionChanged();
        return (pair, result with { BadgeDependencies = ids, Complete = complete });
    }

    internal async Task<ActrDiscoveryAssurance> DiscoverEvidenceAsync(
        ActrDiscoverySnapshot snapshot, string actrId, string digest, CancellationToken cancellation)
    {
        var connection = snapshot.Connection ?? throw DiscoveryConnectionChanged();
        await ConfirmDiscoveryConnectionAsync(cancellation, connection).ConfigureAwait(false);
        var result = await reference.GetProfileAssuranceDetail(connection.FrontId, connection.ServiceId, actrId, digest)
            .WaitAsync(cancellation).ConfigureAwait(false);
        await ConfirmDiscoveryConnectionAsync(cancellation, connection).ConfigureAwait(false);
        return new ActrDiscoveryAssurance(result.ValueJson, result.UnavailableCode);
    }

    private static ActrDiscoveryException DiscoveryConnectionChanged(Exception? cause = null) =>
        new("discovery_service_changed", "The selected Service connection is no longer current. Refresh the graph.", cause);

    private static string RenderDiscoveryId(ActrId id) => $"{id.SerialNumber:x}.{id.Realm}";
}
#endif
