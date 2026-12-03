#if ACTRIUM_RUNTIME_BINDINGS
using System.Net;
using Actrium.Windows;

internal static class RealmFrontProbe
{
    public static async Task RunAsync(string fixtures)
    {
        var root = Path.Combine(fixtures, Guid.NewGuid().ToString("N"));
        var endpoint = new PackageEndpoint(fixtures);
        using var http = new HttpClient(endpoint);
        try
        {
            var discovery = new ActrRealmDiscovery(root, http);
            var realm = await discovery.LoadProfileAsync(discovery.ParseAddress("actr://realm.example/echo"));
            var loader = new ActrRealmFrontLoader(root, null, http);
            using var first = await loader.OpenAsync(realm);
            CoreProbe.Equal(realm.Profile.packageType, first.Launch.ActorType);
            CoreProbe.Equal("echo", first.ServiceType.Name);
            CoreProbe.Equal(true, loader.IsCurrent(realm, first));
            CoreProbe.Equal(1, endpoint.ArchiveDownloads);

            endpoint.Publisher = "publisher-next.json";
            using var warm = await loader.OpenAsync(realm);
            CoreProbe.Equal(first.PublisherIdentity, warm.PublisherIdentity);
            CoreProbe.Equal(first.Launch.Fingerprint, warm.Launch.Fingerprint);
            CoreProbe.Equal(1, endpoint.ArchiveDownloads);

            await File.WriteAllTextAsync(first.Launch.ArchivePath, "bad cache");
            endpoint.WrongArchive = true;
            await RejectAsync(() => loader.OpenAsync(realm));
            CoreProbe.Equal(2, endpoint.ArchiveDownloads);
            endpoint.WrongArchive = false;
            endpoint.Publisher = "publisher-revoked.json";
            await RejectAsync(() => loader.OpenAsync(realm));
            CoreProbe.Equal(false, loader.IsCurrent(realm, warm));
            await VerifyLocalSelectionAsync(root, fixtures, http, endpoint);
            Console.WriteLine("[ok] Realm Front download, Publisher storage identity, warm cache, digest and key revocation");
        }
        finally
        {
            if (Directory.Exists(root))
                Directory.Delete(root, recursive: true);
        }
    }

    private static async Task VerifyLocalSelectionAsync(string root, string fixtures, HttpClient http, PackageEndpoint endpoint)
    {
        var state = Path.Combine(root, "local-selection");
        endpoint.Profile = "profile-local.json";
        endpoint.Publisher = "publisher.json";
        var discovery = new ActrRealmDiscovery(state, http);
        var realm = await discovery.LoadProfileAsync(discovery.ParseAddress("actr://realm.example/echo"));
        var loader = new ActrRealmFrontLoader(state, null, http);
        await RejectAsync(() => loader.OpenAsync(realm));
        var file = Path.Combine(state, "approved.actr");
        File.Copy(Path.Combine(fixtures, "echo-front.zip"), file);
        var downloads = endpoint.ArchiveDownloads;
        using var local = await loader.OpenAsync(realm, file);
        CoreProbe.Equal(true, local.LocalPolicy?.allowRebuild);
        CoreProbe.Equal(downloads, endpoint.ArchiveDownloads);
        endpoint.Publisher = "publisher-next.json";
        await RejectAsync(() => loader.OpenAsync(realm, file));
        CoreProbe.Equal(false, loader.IsCurrent(realm, local));
        Console.WriteLine("[ok] local Realm Front file grant and active rebuild key requirement");
    }

    private static async Task RejectAsync(Func<Task<VerifiedRealmFront>> open)
    {
        try
        {
            using var unexpected = await open();
        }
        catch (InvalidDataException)
        {
            return;
        }
        throw new InvalidOperationException("An unauthorized Realm Front produced a launch description.");
    }

    private sealed class PackageEndpoint(string fixtures) : HttpMessageHandler
    {
        public string Publisher { get; set; } = "publisher.json";
        public string Profile { get; set; } = "profile.json";
        public int ArchiveDownloads { get; private set; }
        public bool WrongArchive { get; set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            var archive = request.RequestUri!.AbsolutePath == "/echo-front.actr";
            var name = request.RequestUri.Host == "realm.example"
                ? request.RequestUri.AbsolutePath == "/.well-known/actr" ? "authority.json" : Profile
                : archive ? "echo-front.zip" : Publisher;
            if (archive)
                ArchiveDownloads++;
            var bytes = archive && WrongArchive
                ? "wrong archive"u8.ToArray()
                : await File.ReadAllBytesAsync(Path.Combine(fixtures, name), cancellationToken);
            return new HttpResponseMessage(HttpStatusCode.OK) { Content = new ByteArrayContent(bytes) };
        }
    }
}
#endif
