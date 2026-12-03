#if ACTRIUM_CORE_BINDINGS && ACTRIUM_RUNTIME_BINDINGS
using uniffi.actr;
using uniffi.actrium_core;
using Core = uniffi.actrium_core.ActriumCoreMethods;
using Runtime = uniffi.actr.ActrMethods;

namespace Actrium.Windows;

internal sealed record VerifiedRealmFront(
    VerifiedActrLaunch Launch, ActrType ServiceType, string PublisherIdentity, string PublisherDomain,
    PublisherPackageKeyInfo SigningKey, LocalRealmFront? LocalPolicy) : IDisposable
{
    public void Dispose() => Launch.Dispose();
}

internal sealed class ActrRealmFrontLoader(string root, string? packageRoot = null, HttpClient? client = null)
{
    private readonly ActrPackageLoader packages = new(root, packageRoot);
    private readonly ActrRealmDiscovery discovery = new(root, client);
    private readonly ActrRealmTrustStore trust = new(root);

    public async Task<VerifiedRealmFront> OpenAsync(DiscoveredRealm realm, string? localFile = null,
        CancellationToken cancellation = default)
    {
        try
        {
            RequireCurrentRealm(realm, cancellation);
            var publisherDomain = Core.ParseActrActorType(realm.Profile.packageType).publisher;
            var publisherUrl = new Uri($"https://{publisherDomain}/.well-known/actr");
            var descriptor = await discovery.FetchAsync(publisherUrl, cancellation).ConfigureAwait(false);
            var publisher = trust.UseLock(() =>
            {
                RequireCurrentRealm(realm, cancellation);
                using var storage = OpenPublisherStore();
                return storage.AcceptPublisherProfile(descriptor, publisherDomain, null, null).profile;
            });
            var localPolicy = LocalPolicy(realm);
            var archive = localPolicy is null
                ? await FetchFixedArchiveAsync(realm.Profile, cancellation).ConfigureAwait(false)
                : await ReadSelectedArchiveAsync(localFile, cancellation).ConfigureAwait(false);
            return PrepareVerifiedFront(realm, publisher, archive, localPolicy, cancellation);
        }
        catch (Exception error) when (error is CoreException or GuestLocalStorageException or ActrException
            or HttpRequestException or System.Text.DecoderFallbackException)
        {
            throw new InvalidDataException("Could not verify the Publisher or the Realm Front selection.", error);
        }
    }

    public static LocalRealmFront? LocalPolicy(DiscoveredRealm realm) =>
        realm.Profile.packages.Single(package => package.reference == realm.Profile.frontPackage).localPath;

    public bool IsCurrent(DiscoveredRealm realm, VerifiedRealmFront front) =>
        trust.UseLock(() => discovery.IsCurrent(realm) && PublisherIsCurrent(front));

    public void CommitInstalledProfile(DiscoveredRealm realm, VerifiedRealmFront front, bool remember) =>
        trust.CommitProfile(realm, () => PublisherIsCurrent(front), remember);

    private bool PublisherIsCurrent(VerifiedRealmFront front)
    {
        try
        {
            using var storage = OpenPublisherStore();
            var publisher = storage.AcceptedPublishers([front.PublisherDomain]).Single();
            return publisher.storageIdentity == front.PublisherIdentity
                && AllowedKeys(publisher, front.LocalPolicy).Any(key => key.id == front.SigningKey.id
                    && key.publicKeyBase64 == front.SigningKey.publicKeyBase64);
        }
        catch (GuestLocalStorageException error)
        {
            throw new InvalidDataException("The accepted Publisher profile is unavailable.", error);
        }
    }

    private VerifiedRealmFront PrepareVerifiedFront(DiscoveredRealm realm, PublisherProfileInfo publisher,
        byte[] archive, LocalRealmFront? localPolicy, CancellationToken cancellation)
    {
        ActrPackageVerificationException.InvalidPackage? verificationError = null;
        foreach (var signingKey in AllowedKeys(publisher, localPolicy))
        {
            cancellation.ThrowIfCancellationRequested();
            var key = Convert.FromBase64String(signingKey.publicKeyBase64);
            VerifiedActrPackageInfo verified;
            try
            {
                verified = Core.VerifyRealmFrontPackage(archive, key, realm.Profile);
            }
            catch (ActrPackageVerificationException.InvalidPackage error)
            {
                verificationError = error;
                continue;
            }
            var service = Runtime.VerifyRealmFront(archive, key, realm.Profile.packageType, realm.Profile.serviceType);
            var identity = publisher.storageIdentity ?? throw new InvalidDataException("Publisher storage identity is missing.");
            var launch = packages.PrepareLaunch(archive, verified, key, cancellation);
            var front = new VerifiedRealmFront(launch, service, identity, publisher.domain, signingKey, localPolicy);
            try
            {
                cancellation.ThrowIfCancellationRequested();
                if (!IsCurrent(realm, front))
                    throw new InvalidDataException("Publisher or Realm trust changed during Front verification.");
                return front;
            }
            catch
            {
                front.Dispose();
                throw;
            }
        }
        throw new InvalidDataException("The Realm Front is not signed by a currently trusted Publisher key.", verificationError);
    }

    private async Task<byte[]> FetchFixedArchiveAsync(RealmProfileInfo profile, CancellationToken cancellation)
    {
        var digest = profile.packageSha256.ToLowerInvariant();
        if (digest.Length != 64 || !digest.All(Uri.IsHexDigit))
            throw new InvalidDataException("The Realm Profile does not contain a valid Front digest.");

        try
        {
            var cached = await ActrPackageLoader.ReadArchiveAsync(packages.CachedArchivePath(digest), cancellation).ConfigureAwait(false);
            if (ActrPackageLoader.ArchiveDigest(cached) == digest)
                return cached;
        }
        catch (Exception error) when (error is FileNotFoundException or DirectoryNotFoundException or InvalidDataException)
        {
            // A missing or unusable cache entry is replaced with a freshly verified download.
        }
        var remote = await discovery.FetchBytesAsync(new Uri(profile.packageHref),
            ActrPackageLoader.MaximumArchiveBytes, cancellation).ConfigureAwait(false);
        if (ActrPackageLoader.ArchiveDigest(remote) != digest)
            throw new InvalidDataException("The Front download does not match the signed Realm digest.");
        return remote;
    }

    private static Task<byte[]> ReadSelectedArchiveAsync(string? localFile, CancellationToken cancellation)
    {
        if (localFile is null)
            throw new InvalidDataException("Choose the local Front file selected by the Realm.");
        return ActrPackageLoader.ReadArchiveAsync(localFile, cancellation, requireLocalFile: true);
    }

    private void RequireCurrentRealm(DiscoveredRealm realm, CancellationToken cancellation)
    {
        cancellation.ThrowIfCancellationRequested();
        if (!discovery.IsCurrent(realm))
            throw new InvalidDataException("The Realm Profile changed during Front verification.");
    }

    private GuestLocalStorage OpenPublisherStore()
    {
        var data = Path.Combine(root, "actr");
        Directory.CreateDirectory(data);
        return new GuestLocalStorage(Path.Combine(data, "guest-storage.db"));
    }

    private static IEnumerable<PublisherPackageKeyInfo> AllowedKeys(PublisherProfileInfo publisher, LocalRealmFront? localPolicy) =>
        publisher.packageSigningKeys.Where(key =>
            localPolicy is null
                ? key.status is "active" or "retired"
                : key.id == localPolicy.signingKeyId
                    && (key.status == "active" || !localPolicy.allowRebuild && key.status == "retired"));
}
#endif
