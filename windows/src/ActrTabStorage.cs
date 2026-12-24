using System.Text.Json;
#if ACTRIUM_CORE_BINDINGS
using System.Security.Cryptography;
using uniffi.actrium_core;
#endif

namespace Actrium.Windows;

internal sealed class ActrTabStorage : IDisposable
{
#if ACTRIUM_CORE_BINDINGS
    private readonly object gate = new();
    private readonly string storageDirectory;
    private readonly string origin;
    private readonly IReadOnlyList<string> permissions;
    private GuestLocalStorage? storage;
    private bool disposed;

    private ActrTabStorage(string storageDirectory, string origin, IReadOnlyList<string> permissions)
    {
        this.storageDirectory = storageDirectory;
        this.origin = origin;
        this.permissions = permissions;
    }
#endif

    internal Func<string, Guid>? RegisterPreview { get; set; }

    public string DocumentId { get; } = Guid.NewGuid().ToString("N");

    public static ActrTabStorage? Prepare(string root, string? privateRoot, VerifiedActrLaunch package,
        (string PublisherIdentity, string ApplicationTemplateId)? realmStorage)
    {
#if ACTRIUM_CORE_BINDINGS
        var permissions = package.RequiredCapabilities.Concat(package.OptionalCapabilities).ToArray();
        if (!permissions.Any(value => value == "host:file-storage" || value.StartsWith("host:file-storage.", StringComparison.Ordinal)
            || value == "host:local-storage"
            || value.StartsWith("host:local-storage.", StringComparison.Ordinal)))
            return null;
        var program = package.ActorType[..package.ActorType.LastIndexOf('@')];
        var origin = $"signed:{package.SigningPublicKey}:{program}";
        var storageDirectory = Path.Combine(privateRoot ?? root, "actr");
        if (realmStorage is { } realm)
        {
            try
            {
                using var resolver = privateRoot is null
                    ? OpenDatabase(storageDirectory)
                    : OpenPublisherDatabase(Path.Combine(root, "actr"));
                origin = resolver.AuthorizedSignedOrigin($"{origin}:{realm.ApplicationTemplateId}", realm.PublisherIdentity);
            }
            catch (GuestLocalStorageException error)
            {
                throw new InvalidDataException("The application storage could not be prepared for the verified Publisher.", error);
            }
        }
        return new ActrTabStorage(storageDirectory, origin, permissions);
#else
        return null;
#endif
    }

    public string Perform(JsonElement payload)
    {
#if ACTRIUM_CORE_BINDINGS
        var documentId = payload.GetProperty("documentId").GetString();
        var operation = payload.GetProperty("operation").GetString();
        if (documentId == DocumentId && operation is "fileSave" or "fileGet" or "fileRemove")
        {
            var method = operation[4..].ToLowerInvariant();
            if (!permissions.Contains("host:file-storage") && !permissions.Contains("host:file-storage." + method))
                throw new InvalidOperationException("File storage is outside this document's permissions.");
            using var envelope = JsonDocument.Parse(payload.GetProperty("inputJson").GetString()!);
            var request = envelope.RootElement.GetProperty("value").GetString()!;
            using var command = JsonDocument.Parse(request);
            var action = command.RootElement.GetProperty("action").GetString();
            var allowed = method switch
            {
                "save" => action is "write" or "abort" or "finish",
                "get" => action is "get" or "read" or "open",
                _ => action == "remove"
            };
            if (!allowed) throw new InvalidDataException("Invalid file operation.");
            lock (gate)
            {
                ObjectDisposedException.ThrowIf(Volatile.Read(ref disposed), this);
                if (action == "open")
                {
                    var register = RegisterPreview ?? throw new InvalidOperationException("No file preview registry.");
                    var id = command.RootElement.GetProperty("fileId").GetGuid();
                    var path = (storage ??= OpenDatabase(storageDirectory)).StageFile(origin, id.ToString(), Path.GetTempPath());
                    return JsonSerializer.Serialize(JsonSerializer.Serialize(register(path)));
                }
                return JsonSerializer.Serialize((storage ??= OpenDatabase(storageDirectory))
                    .FileOperation(origin, DocumentId, request));
            }
        }
        if (documentId != DocumentId || string.IsNullOrEmpty(operation)
            || !(permissions.Contains("host:local-storage") || permissions.Contains("host:local-storage." + operation)))
            throw new InvalidOperationException("The ACTR storage operation is outside this document's permissions.");

        using var input = JsonDocument.Parse(payload.GetProperty("inputJson").GetString()!);
        var arguments = input.RootElement;
        var key = arguments.GetProperty("key").GetString() ?? throw new InvalidDataException("Missing ACTR storage key.");
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(Volatile.Read(ref disposed), this);
            return PerformOperation(storage ??= OpenDatabase(storageDirectory), operation, key, arguments);
        }
#else
        throw new PlatformNotSupportedException("ACTR storage requires the Core bindings.");
#endif
    }

#if ACTRIUM_CORE_BINDINGS
    private string PerformOperation(GuestLocalStorage store, string operation, string key, JsonElement arguments)
    {
        switch (operation)
        {
            case "getItem":
                return JsonSerializer.Serialize(store.GetItem(origin, key));
            case "setItem":
                if (!arguments.TryGetProperty("value", out var value) || value.ValueKind != JsonValueKind.String)
                    throw new InvalidDataException("The ACTR storage setItem value must be a string.");
                store.SetItem(origin, key, value.GetString()!);
                break;
            case "removeItem":
                store.RemoveItem(origin, key);
                break;
            case "replaceItems":
                var replacement = arguments.GetProperty("replacement");
                store.ReplaceItems(origin, key, replacement.GetProperty("expected").GetString(),
                    replacement.GetProperty("remove").EnumerateArray().Select(item => item.GetString()!).ToArray(),
                    replacement.GetProperty("set").EnumerateArray().Select(item =>
                        new GuestLocalStorageItem(item.GetProperty("key").GetString()!, item.GetProperty("value").GetString()!)).ToArray());
                break;
            default:
                throw new InvalidDataException("Unknown ACTR storage operation.");
        }
        return "null";
    }

    private static GuestLocalStorage OpenPublisherDatabase(string directory) =>
        new(Path.Combine(directory, "guest-storage.db"));

    private static GuestLocalStorage OpenDatabase(string directory)
    {
        try
        {
            Directory.CreateDirectory(directory);
            var database = Path.Combine(directory, "guest-storage-encrypted.sqlite");
            var key = LoadOrCreateKey(database, Path.Combine(directory, "guest-storage.key"));
            try
            {
                using var publisher = OpenPublisherDatabase(directory);
                return GuestLocalStorage.NewEncryptedSplit(database, publisher, key);
            }
            finally
            {
                CryptographicOperations.ZeroMemory(key);
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or CryptographicException
            or GuestLocalStorageException)
        {
            throw new ActrOpenException(ActrOpenFailure.StorageFailed, "The encrypted Guest storage could not be opened.", error);
        }
    }

    private static byte[] LoadOrCreateKey(string database, string keyFile)
    {
        try
        {
            return ReadKey(keyFile);
        }
        catch (FileNotFoundException)
        {
            try
            {
                _ = File.GetAttributes(database);
            }
            catch (FileNotFoundException)
            {
                PublishKey(keyFile);
            }

            // Another process can publish the key and create the database between these reads.
            return ReadKey(keyFile);
        }
    }

    private static byte[] ReadKey(string keyFile) =>
        ProtectedData.Unprotect(File.ReadAllBytes(keyFile), null, DataProtectionScope.CurrentUser);

    private static void PublishKey(string keyFile)
    {
        var key = RandomNumberGenerator.GetBytes(32);
        var temporary = keyFile + "." + Guid.NewGuid().ToString("N");
        try
        {
            var protectedKey = ProtectedData.Protect(key, null, DataProtectionScope.CurrentUser);
            using (var file = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                file.Write(protectedKey);
                file.Flush(flushToDisk: true);
            }
            try
            {
                File.Move(temporary, keyFile);
            }
            catch (IOException) when (File.Exists(keyFile))
            {
                // Another process published its key first. The caller reads that key.
            }
        }
        finally
        {
            CryptographicOperations.ZeroMemory(key);
            File.Delete(temporary);
        }
    }
#endif

    public void Dispose()
    {
#if ACTRIUM_CORE_BINDINGS
        // Reject queued operations while waiting for the current SQLite call.
        Volatile.Write(ref disposed, true);
        lock (gate)
        {
            storage?.Dispose();
            storage = null;
        }
#endif
    }
}
