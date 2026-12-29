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
        VerifyWorkspaceFiles(root, launch);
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

    private static string FileInput(object request) =>
        JsonSerializer.Serialize(new { key = "", value = JsonSerializer.Serialize(request) });

    private static JsonElement FileCall(ActrTabStorage tab, string operation, object request) =>
        JsonSerializer.Deserialize<JsonElement>(JsonSerializer.Deserialize<string>(Perform(tab, operation, FileInput(request)))!);

    private static void VerifyWorkspaceFiles(string root, VerifiedActrLaunch launch)
    {
        var profile = Path.Combine(root, "workspace");
        ActrTabStorage Open(params string[] capabilities) =>
            ActrTabStorage.Prepare(profile, null, launch with { RequiredCapabilities = capabilities, OptionalCapabilities = [] }, null)
            ?? throw new InvalidOperationException("Missing workspace storage.");
        using var writer = Open("host:fs.write");
        using var editor = Open("host:fs.edit");
        using var reader = Open("host:file-storage.get");
        var write = new { action = "writeText", name = "sample.txt", content = "first\r\nsecond" };
        var fileId = FileCall(writer, "writeText", write).GetProperty("fileId").GetGuid();
        var append = new { action = "editText", fileId, insertAt = "end", newString = "123123" };
        CoreProbe.Throws<InvalidOperationException>(() => Perform(reader, "editText", FileInput(append)));
        CoreProbe.Throws<InvalidOperationException>(() => Perform(writer, "editText", FileInput(append)));
        CoreProbe.Throws<InvalidOperationException>(() => Perform(editor, "writeText", FileInput(write)));
        CoreProbe.Throws<InvalidDataException>(() => Perform(writer, "writeText", FileInput(append)));
        CoreProbe.Throws<InvalidDataException>(() => Perform(reader, "fileGet", FileInput(append)));
        using var references = new ActrFileReferences();
        string location = "";
        reader.RegisterPreview = path => { location = path; return references.RegisterStored(path); };
        var open = new { action = "open", fileId };
        CoreProbe.Throws<InvalidOperationException>(() => editor.PerformAsync(JsonSerializer.SerializeToElement(
            new { documentId = reader.DocumentId, operation = "editText", inputJson = FileInput(append) })).GetAwaiter().GetResult());
        var original = new { action = "editText", reference = true, fileId, insertAt = "end", newString = "new" };
        CoreProbe.Throws<InvalidOperationException>(() => Perform(editor, "editText", FileInput(original)));
        using var granted = Open("host:fs", "host:file-reference.write");
        VerifyOriginalEdits(root, granted);
        var previous = FileCall(reader, "fileGet", open).GetGuid();
        CoreProbe.Equal(fileId, FileCall(editor, "editText", append).GetProperty("fileId").GetGuid());
        var change = new { action = "editText", fileId, oldString = "second", newString = "\u4fee\u6539" };
        CoreProbe.Equal(1, FileCall(editor, "editText", change).GetProperty("replacements").GetInt32());
        var current = FileCall(reader, "fileGet", open).GetGuid();
        CoreProbe.Equal(false, previous == current);
        CoreProbe.Equal("first\r\n\u4fee\u6539\r\n123123\r\n", File.ReadAllText(location));
        using var importer = Open("host:file-storage.save");
        VerifyLargeAttachment(importer, reader, editor, references);
        Console.WriteLine("[ok] workspace text permissions, insert, replace and reopen");
    }

    private static void VerifyOriginalEdits(string root, ActrTabStorage tab)
    {
        var path = Path.Combine(root, "original.txt");
        File.WriteAllText(path, "before");
        using var files = new ActrFileReferences();
        var fileId = files.Select([path]).Single().FileId;
        var authorized = false;
        tab.EditReference = async (id, command, token) =>
        {
            using var lease = files.Acquire(id);
            var result = await ActrReferenceEdit.SaveAsync(lease, command, System.Diagnostics.Stopwatch.StartNew(), token,
                () => { if (!authorized) throw new InvalidOperationException("Revoked"); });
            return JsonSerializer.Serialize(result);
        };
        var change = new { action = "editText", reference = true, fileId, oldString = "before", newString = "after" };
        CoreProbe.Throws<InvalidOperationException>(() => FileCall(tab, "editText", change));
        CoreProbe.Equal("before", File.ReadAllText(path));
        authorized = true;
        var edited = FileCall(tab, "editText", change);
        CoreProbe.Equal(1, edited.GetProperty("replacements").GetInt32());
        CoreProbe.Equal("after", File.ReadAllText(path));
        using var previous = files.Acquire(fileId);
        CoreProbe.Equal(previous.Version, edited.GetProperty("version").GetGuid());
        var write = new { action = "writeText", reference = true, fileId, content = "final" };
        var saved = FileCall(tab, "writeText", write);
        CoreProbe.Equal(fileId, saved.GetProperty("fileId").GetGuid());
        CoreProbe.Equal(false, previous.Version == saved.GetProperty("version").GetGuid());
        CoreProbe.Throws<IOException>(previous.RequireCurrent);
        CoreProbe.Equal("final", File.ReadAllText(path));
        CoreProbe.Equal(false, Directory.EnumerateFiles(root, ".actrium-*.tmp").Any());
        Console.WriteLine("[ok] original file edit, revocation, version refresh and cleanup");
    }

    private static void VerifyLargeAttachment(ActrTabStorage importer, ActrTabStorage reader,
        ActrTabStorage editor, ActrFileReferences references)
    {
        const int chunk = ActrFileReferences.ReadChunkBytes;
        const int size = 1024 * 1024;
        var base64 = Convert.ToBase64String(Encoding.UTF8.GetBytes(new string('a', chunk - 1) + "\n"));
        for (var offset = 0; offset < size; offset += chunk)
            FileCall(importer, "fileSave", new { action = "write", transfer = 1, offset, base64 });
        var saved = FileCall(importer, "fileSave", new
        {
            action = "finish", transfer = 1, offset = size, name = "large.txt", type = "text/plain"
        });
        var fileId = saved.GetProperty("fileId").GetGuid();
        var edit = new { action = "editText", fileId, insertAt = "end", newString = "123123" };
        CoreProbe.Equal(size + 7, FileCall(editor, "editText", edit).GetProperty("size").GetInt32());
        var opened = FileCall(reader, "fileGet", new { action = "open", fileId }).GetGuid();
        using var selected = references.Acquire(opened);
        var tail = selected.ReadAsync(size, 7, default).GetAwaiter().GetResult();
        CoreProbe.Equal("123123\n", Encoding.UTF8.GetString(tail));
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
        store.PerformAsync(JsonSerializer.SerializeToElement(new { documentId = store.DocumentId, operation, inputJson })).GetAwaiter().GetResult();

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

        static string Run(ActrTabStorage tab, string operation, string inputJson) => Perform(tab, operation, inputJson);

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
