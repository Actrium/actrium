#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
using uniffi.actr;
using Core = uniffi.actrium_core.ActriumCoreMethods;

namespace Actrium.Windows;

internal sealed partial class ActrRealmService
{
    // Signaling caps the candidate response at this size.
    private const uint DiscoveryCandidateLimit = 64;

    private ActrDiscoveryConnection DiscoveryConnection()
    {
        lifetime.Token.ThrowIfCancellationRequested();
        return new ActrDiscoveryConnection(RenderDiscoveryId(reference.ActrId()), RenderDiscoveryId(target), "rpc");
    }

    internal async Task<ActrDiscoveryConnection> ConfirmDiscoveryConnectionAsync(CancellationToken cancellation)
    {
        await reference.PreparePeerRpc(target, 5_000).WaitAsync(cancellation).ConfigureAwait(false);
        return DiscoveryConnection();
    }

    internal async Task<ActrDiscoveryInstances> DiscoverProfileInstancesAsync(string actrType, CancellationToken cancellation)
    {
        var parts = Core.ParseActrType(actrType);
        var type = new ActrType(parts.publisher, parts.name, parts.version);
        try
        {
            var candidates = await reference.DiscoverProfileCandidates(type, DiscoveryCandidateLimit)
                .WaitAsync(cancellation).ConfigureAwait(false);
            var ids = candidates.Where(candidate => candidate.Realm == plan.Realm.Profile.realmName)
                .Select(RenderDiscoveryId).Distinct(StringComparer.Ordinal).Order(StringComparer.Ordinal).ToArray();
            return new ActrDiscoveryInstances(actrType, ids, LimitReached: candidates.Length >= DiscoveryCandidateLimit);
        }
        catch (ActrException.NotFound)
        {
            cancellation.ThrowIfCancellationRequested();
            return new ActrDiscoveryInstances(actrType, []);
        }
        catch (ActrException error)
        {
            cancellation.ThrowIfCancellationRequested();
            return new ActrDiscoveryInstances(actrType, [], ErrorMessage: error.Message);
        }
    }

    internal async Task<ActrDiscoveryAssurance> ReviewDiscoveryAsync(ActrDiscoverySnapshot snapshot, CancellationToken cancellation)
    {
        var connection = RequireDiscoveryConnection(snapshot.Connection);
        var candidates = snapshot.Instances.SelectMany(instances => instances.ActrIds).Distinct(StringComparer.Ordinal).ToArray();
        var result = await reference.GetApplicationAssurance(connection.FrontId, connection.ServiceId, candidates)
            .WaitAsync(cancellation).ConfigureAwait(false);
        RequireDiscoveryConnection(connection);
        return new ActrDiscoveryAssurance(result.ValueJson, result.UnavailableCode);
    }

    internal async Task<ActrDiscoveryAssurance> DiscoverEvidenceAsync(
        ActrDiscoverySnapshot snapshot, string actrId, string digest, CancellationToken cancellation)
    {
        var connection = RequireDiscoveryConnection(snapshot.Connection);
        var result = await reference.GetActrAssuranceDetail(connection.FrontId, actrId, digest)
            .WaitAsync(cancellation).ConfigureAwait(false);
        RequireDiscoveryConnection(connection);
        return new ActrDiscoveryAssurance(result.ValueJson, result.UnavailableCode);
    }

    internal ActrDiscoveryConnection RequireDiscoveryConnection(ActrDiscoveryConnection? expected)
    {
        if (expected is null || DiscoveryConnection() != expected)
            throw new ActrDiscoveryException("discovery_service_changed", "The selected Service connection changed. Refresh the graph.");
        return expected;
    }

    private static string RenderDiscoveryId(ActrId id) => $"{id.SerialNumber:x}.{id.Realm}";
}
#endif
