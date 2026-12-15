using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Actrium.Windows;
using uniffi.actrium_core;
using Core = uniffi.actrium_core.ActriumCoreMethods;

internal static class LocalPackageProbe
{
    public static async Task RunAsync(string fixtures)
    {
        var root = Path.Combine(fixtures, Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(root);
        try
        {
            await VerifyLocalLoadAsync(root, fixtures);
            VerifyWindowsPaths(root);
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    private static async Task VerifyLocalLoadAsync(string root, string fixtures)
    {
        var source = Path.Combine(root, "selected.actr");
        File.Copy(Path.Combine(fixtures, "echo-front.zip"), source);
        var key = Convert.ToBase64String(File.ReadAllBytes(Path.Combine(fixtures, "package-key.bin")));
        await File.WriteAllTextAsync(Path.Combine(root, "trusted-keys.json"),
            JsonSerializer.Serialize(new[] { new { public_key = key } }));

        var loader = new ActrPackageLoader(root);
        using var launch = await loader.OpenLocalAsync(source);
        CoreProbe.Equal("publisher.example/echo-front@1.0.0", launch.ActorType);
        CoreProbe.Equal("Echo", launch.Title);
        CoreProbe.Equal(16, launch.Fingerprint.Length);
        CoreProbe.Equal("workload/guest.js", launch.Entry);
        CoreProbe.Equal(
            await File.ReadAllTextAsync(Path.Combine(fixtures, "workload", "guest.js")),
            await File.ReadAllTextAsync(Path.Combine(launch.ContentRoot, "workload", "guest.js")));
        CoreProbe.Equal(true, File.Exists(Path.Combine(launch.ContentRoot, "contracts", "echo.proto")));
        VerifyStorage(root, launch);
        await VerifyEncryptedStorageAsync(root, launch);
        VerifyRealmStorage(root, fixtures, launch);

        await File.WriteAllTextAsync(source, "changed");
        await ThrowsAsync<InvalidDataException>(() => loader.OpenLocalAsync(source));

        using var reopened = await loader.OpenLocalAsync(launch.ArchivePath);
        CoreProbe.Equal(launch.Fingerprint, reopened.Fingerprint);
        CoreProbe.Equal(launch.Digest, reopened.Digest);
        CoreProbe.Equal(false, launch.ContentRoot == reopened.ContentRoot);
        await File.WriteAllTextAsync(launch.ArchivePath, "replaced cache");
        await ThrowsAsync<InvalidDataException>(() => loader.OpenLocalAsync(launch.ArchivePath));
        Console.WriteLine("[ok] local trusted .actr import, fixed launch data, extracted assets and cache revalidation");
    }

    private static void VerifyStorage(string root, VerifiedActrLaunch launch)
    {
        using var storage = ActrTabStorage.Prepare(root, null, launch, null)
            ?? throw new InvalidOperationException("The package must declare local storage.");

        const string key = """{"key":"theme"}""";
        Perform(storage, "setItem", """{"key":"theme","value":"dark"}""");
        foreach (var invalid in new[] { key, """{"key":"theme","value":null}""", """{"key":"theme","value":1}""" })
        {
            CoreProbe.Throws<InvalidDataException>(() => Perform(storage, "setItem", invalid));
            CoreProbe.Equal("\"dark\"", Perform(storage, "getItem", key));
        }
        Perform(storage, "setItem", """{"key":"theme","value":""}""");
        CoreProbe.Equal("\"\"", Perform(storage, "getItem", key));

        var privateRoot = Path.Combine(root, "private");
        using var privateStorage = ActrTabStorage.Prepare(root, privateRoot, launch, null)
            ?? throw new InvalidOperationException("The private tab must have its own storage.");
        CoreProbe.Equal("null", Perform(privateStorage, "getItem", key));
        Perform(privateStorage, "setItem", """{"key":"theme","value":"private"}""");
        CoreProbe.Equal("\"private\"", Perform(privateStorage, "getItem", key));
        CoreProbe.Equal("\"\"", Perform(storage, "getItem", key));
        privateStorage.Dispose();
        CoreProbe.Throws<ObjectDisposedException>(() => Perform(privateStorage, "getItem", key));
        File.Delete(Path.Combine(privateRoot, "actr", "guest-storage-encrypted.sqlite"));
    }

    private static void VerifyRealmStorage(string root, string fixtures, VerifiedActrLaunch launch)
    {
        root = Path.Combine(root, "realm-storage");
        var data = Directory.CreateDirectory(Path.Combine(root, "actr")).FullName;
        string Read(string file) => File.ReadAllText(Path.Combine(fixtures, file));
        var authority = Core.AcceptRealmAuthority(Read("authority.json"), "realm.example", null, null);
        var archive = File.ReadAllBytes(launch.ArchivePath);
        var signingKey = Convert.FromBase64String(launch.SigningPublicKey);

        AppProfileInfo ReadProfile(string file, string realm) =>
            Core.AcceptAppProfileUpdate(Read(file), $"{realm}@realm.example",
                authority.signedKeysJson, null, authority.pinsJson, null).profile
                ?? throw new InvalidOperationException("Expected an active Realm Profile.");

        var first = ReadProfile("profile.json", "echo");
        var peer = ReadProfile("profile-template-peer.json", "echo-peer");
        var other = ReadProfile("profile-template-other.json", "echo-other");
        Core.VerifyRealmFrontPackage(archive, signingKey, first);
        Core.VerifyRealmFrontPackage(archive, signingKey, other);
        var peerArchive = File.ReadAllBytes(Path.Combine(fixtures, "echo-peer-front.zip"));
        var verifiedPeer = Core.VerifyRealmFrontPackage(peerArchive, signingKey, peer);
        using var peerLaunch = new ActrPackageLoader(root).PrepareLaunch(peerArchive, verifiedPeer, signingKey, CancellationToken.None);
        CoreProbe.Equal("publisher.example/echo-peer-front@1.0.0", peerLaunch.ActorType);
        using var publisher = new GuestLocalStorage(Path.Combine(data, "guest-storage.db"));
        var identity = publisher.AcceptPublisherProfile(Read("publisher.json"), "publisher.example", null, null)
            .profile.storageIdentity ?? throw new InvalidOperationException("Expected a verified Publisher identity.");

        ActrTabStorage OpenStorage(AppProfileInfo profile, VerifiedActrLaunch front, string? privateRoot) =>
            ActrTabStorage.Prepare(root, privateRoot, front, (identity, profile.applicationTemplateId))
            ?? throw new InvalidOperationException($"{profile.realmName} must declare local storage.");

        void VerifyTemplateScope(string? privateRoot)
        {
            const string key = """{"key":"theme"}""";
            using var firstStorage = OpenStorage(first, launch, privateRoot);
            using var peerStorage = OpenStorage(peer, peerLaunch, privateRoot);
            using var otherStorage = OpenStorage(other, launch, privateRoot);
            CoreProbe.Equal("null", Perform(firstStorage, "getItem", key));
            Perform(firstStorage, "setItem", """{"key":"theme","value":"dark"}""");
            CoreProbe.Equal("\"dark\"", Perform(peerStorage, "getItem", key));
            CoreProbe.Equal("null", Perform(otherStorage, "getItem", key));
        }

        VerifyTemplateScope(null);
        VerifyTemplateScope(Path.Combine(root, "private-realm"));
        Console.WriteLine("[ok] Realm Guest storage follows the template across Front changes and remains isolated across templates and private profiles");
    }

    private static string Perform(ActrTabStorage store, string operation, string inputJson) =>
        store.Perform(JsonSerializer.SerializeToElement(new { documentId = store.DocumentId, operation, inputJson }));

    private static async Task VerifyEncryptedStorageAsync(string root, VerifiedActrLaunch launch)
    {
        root = Path.Combine(root, "encrypted");
        var directory = Directory.CreateDirectory(Path.Combine(root, "actr")).FullName;
        var database = Path.Combine(directory, "guest-storage-encrypted.sqlite");
        var keyFile = Path.Combine(directory, "guest-storage.key");
        const string marker = "plaintext-marker-for-encrypted-windows-guest-storage";
        const string input = """{"key":"upgrade"}""";
        var program = launch.ActorType[..launch.ActorType.LastIndexOf('@')];
        using (var legacy = new GuestLocalStorage(Path.Combine(directory, "guest-storage.db")))
            legacy.SetItem($"signed:{launch.SigningPublicKey}:{program}", "upgrade", "legacy");

        using (var tab = ActrTabStorage.Prepare(root, null, launch, null)!)
            CoreProbe.Equal("null", Run(tab, "getItem", input));

        var simultaneousRoot = Path.Combine(root, "first-open");
        await Task.WhenAll(Enumerable.Range(0, 4).Select(index => Task.Run(() =>
        {
            using var tab = ActrTabStorage.Prepare(simultaneousRoot, null, launch, null)!;
            Run(tab, "setItem", JsonSerializer.Serialize(new { key = $"key-{index}", value = marker }));
        })));
        using (var tab = ActrTabStorage.Prepare(simultaneousRoot, null, launch, null)!)
            foreach (var index in Enumerable.Range(0, 4))
                CoreProbe.Equal(JsonSerializer.Serialize(marker), Run(tab, "getItem", JsonSerializer.Serialize(new { key = $"key-{index}" })));

        using (var tab = ActrTabStorage.Prepare(root, null, launch, null)!)
            Run(tab, "setItem", JsonSerializer.Serialize(new { key = "upgrade", value = marker }));
        using (var tab = ActrTabStorage.Prepare(root, null, launch, null)!)
            CoreProbe.Equal(JsonSerializer.Serialize(marker), Run(tab, "getItem", input));

        var encrypted = File.ReadAllBytes(database);
        CoreProbe.Equal(-1, encrypted.AsSpan().IndexOf(Encoding.UTF8.GetBytes(marker)));
        using (var unkeyed = new GuestLocalStorage(database))
            CoreProbe.Throws<GuestLocalStorageException.DatabaseFailure>(() => unkeyed.GetItem("unused", "upgrade"));

        File.Delete(keyFile);
        AssertUnlockFails(root, launch, input);
        CoreProbe.Equal(false, File.Exists(keyFile));
        File.WriteAllBytes(keyFile, ProtectedData.Protect(RandomNumberGenerator.GetBytes(32), null, DataProtectionScope.CurrentUser));
        AssertUnlockFails(root, launch, input);
        CoreProbe.Equal(true, encrypted.AsSpan().SequenceEqual(File.ReadAllBytes(database)));
        Console.WriteLine("[ok] Windows Guest SQLCipher, DPAPI, discarded legacy values and locked database handling");

        static string Run(ActrTabStorage tab, string operation, string inputJson) => tab.Perform(
            JsonSerializer.SerializeToElement(new { documentId = tab.DocumentId, operation, inputJson }));

        static void AssertUnlockFails(string profile, VerifiedActrLaunch package, string args)
        {
            using var tab = ActrTabStorage.Prepare(profile, null, package, null)!;
            CoreProbe.Throws<ActrOpenException>(() => Run(tab, "getItem", args));
        }
    }

    private static void VerifyWindowsPaths(string root)
    {
        foreach (var path in new[]
        {
            "../outside", "sub/../outside", "sub\\file", "/absolute", "C:/file",
            "assets/package.js:alternate", "workload/aux.js", "workload/COM¹.js", "assets/trailing."
        })
        {
            try
            {
                ActrPackageLoader.ResolveEntryPath(root, path);
            }
            catch (InvalidDataException)
            {
                continue;
            }
            throw new InvalidOperationException($"Accepted an unsafe Windows archive path: {path}");
        }
    }

    private static async Task ThrowsAsync<T>(Func<Task<VerifiedActrLaunch>> action) where T : Exception
    {
        try
        {
            using var unexpected = await action();
        }
        catch (T)
        {
            return;
        }
        throw new InvalidOperationException($"Expected {typeof(T).Name}.");
    }
}
