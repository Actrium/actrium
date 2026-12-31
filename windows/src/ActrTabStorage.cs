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

    internal Func<Guid, string, string?, CancellationToken, Task<string>>? Original { get; set; }
    internal Func<Guid, string, CancellationToken, Task<string>>? EditReference { get; set; }
#endif

    internal Func<string, Guid>? RegisterPreview { get; set; }

    public string DocumentId { get; } = Guid.NewGuid().ToString("N");

    public static ActrTabStorage? Prepare(string root, string? privateRoot, VerifiedActrLaunch package,
        (string PublisherIdentity, string ApplicationTemplateId)? realmStorage)
    {
#if ACTRIUM_CORE_BINDINGS
        var permissions = package.RequiredCapabilities.Concat(package.OptionalCapabilities).ToArray();
        if (!permissions.Any(value => value == "host:file-storage" || value.StartsWith("host:file-storage.", StringComparison.Ordinal)
            || value is "host:fs" or "host:fs.write" or "host:fs.edit"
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

    public Task<string> PerformAsync(JsonElement payload, CancellationToken cancellation = default)
    {
#if ACTRIUM_CORE_BINDINGS
        var documentId = payload.GetProperty("documentId").GetString();
        var operation = payload.GetProperty("operation").GetString();
        if (documentId != DocumentId || string.IsNullOrEmpty(operation))
            throw new InvalidOperationException("The ACTR storage operation is outside this document's permissions.");
        if (operation is "fileSave" or "fileGet" or "fileRemove" or "writeText" or "editText")
            return PerformFileAsync(operation, payload, cancellation);
        if (!permissions.Contains("host:local-storage") && !permissions.Contains("host:local-storage." + operation))
            throw new InvalidOperationException("The ACTR storage operation is outside this document's permissions.");

        using var input = JsonDocument.Parse(payload.GetProperty("inputJson").GetString()!);
        var arguments = input.RootElement;
        var key = arguments.GetProperty("key").GetString() ?? throw new InvalidDataException("Missing ACTR storage key.");
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(Volatile.Read(ref disposed), this);
            return Task.FromResult(PerformOperation(storage ??= OpenDatabase(storageDirectory), operation, key, arguments));
        }
#else
        throw new PlatformNotSupportedException("ACTR storage requires the Core bindings.");
#endif
    }

#if ACTRIUM_CORE_BINDINGS
    private static readonly JsonSerializerOptions FileJson = new() { Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping };

    private Task<string> PerformFileAsync(string operation, JsonElement payload, CancellationToken cancellation)
    {
        var (module, method) = operation switch
        {
            "writeText" => ("host:fs", "write"),
            "editText" => ("host:fs", "edit"),
            "fileSave" => ("host:file-storage", "save"),
            "fileGet" => ("host:file-storage", "get"),
            "fileRemove" => ("host:file-storage", "remove"),
            _ => throw new InvalidDataException("Invalid file operation.")
        };
        if (!permissions.Contains(module) && !permissions.Contains($"{module}.{method}"))
            throw new InvalidOperationException("File operation is outside this document's permissions.");
        var input = payload.GetProperty("inputJson").GetString() ?? throw new InvalidDataException("Missing file request.");
        if (System.Text.Encoding.UTF8.GetByteCount(input) > 512 * 1024)
            throw new InvalidDataException("File request is too large.");
        using var envelope = JsonDocument.Parse(input);
        var request = envelope.RootElement.GetProperty("value").GetString() ?? throw new InvalidDataException("Missing file command.");
        if (System.Text.Encoding.UTF8.GetByteCount(request) > 360_000)
            throw new InvalidDataException("File command is too large.");
        using var command = JsonDocument.Parse(request);
        var action = command.RootElement.GetProperty("action").GetString();
        var allowed = operation switch
        {
            "fileSave" => action is "write" or "abort" or "finish",
            "fileGet" => action is "get" or "open" or "retain" or "refresh" or "restore",
            "fileRemove" => action is "remove" or "forget",
            _ => action == operation
        };
        if (!allowed) throw new InvalidDataException("Invalid file operation.");
        ObjectDisposedException.ThrowIf(Volatile.Read(ref disposed), this);
        cancellation.ThrowIfCancellationRequested();
        if (action is "retain" or "refresh" or "restore" or "forget")
            return OriginalAsync(action, command.RootElement.GetProperty("fileId").GetGuid(), cancellation);
        if (module == "host:fs" && command.RootElement.TryGetProperty("reference", out var reference) && reference.GetBoolean())
        {
            if (!permissions.Contains("host:file-reference.write") && !permissions.Contains("host:file-reference"))
                throw new InvalidOperationException("Original file writes were not declared.");
            var edit = EditReference ?? throw new InvalidOperationException("Original file editing is unavailable.");
            // The reference flag routes the request in the Host. Rust accepts only the text command.
            var fields = command.RootElement.EnumerateObject().Where(field => field.Name != "reference")
                .ToDictionary(field => field.Name, field => field.Value);
            return edit(command.RootElement.GetProperty("fileId").GetGuid(), JsonSerializer.Serialize(fields, FileJson), cancellation);
        }
        if (module == "host:fs") return MutateStoredAsync(request, cancellation);
        Guid? openId = action == "open" ? command.RootElement.GetProperty("fileId").GetGuid() : null;
        return Task.FromResult(PerformStored(openId, request, cancellation));
    }

    private async Task<string> OriginalAsync(string action, Guid id, CancellationToken cancellation)
    {
        var handle = Original ?? throw new InvalidOperationException("Original file storage unavailable.");
        var scope = "original-grants:" + origin;
        var key = id.ToString("D");
        string? previous;
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(disposed, this);
            var store = storage ??= OpenDatabase(storageDirectory);
            previous = store.GetItem(scope, key);
            if (action == "forget") store.RemoveItem(scope, key);
        }
        if (previous is null && action is "refresh" or "restore")
            throw new IOException("Select the original file again.");
        var result = await handle(id, action, previous, cancellation).ConfigureAwait(false);
        if (action is "restore" or "forget") return JsonSerializer.Serialize(result);
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(disposed, this);
            cancellation.ThrowIfCancellationRequested();
            storage!.ReplaceItems(scope, key, previous, Array.Empty<string>(), new[] { new GuestLocalStorageItem(key, result) });
        }
        return JsonSerializer.Serialize("null");
    }

    private async Task<string> MutateStoredAsync(string request, CancellationToken cancellation)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        deadline.CancelAfter(TimeSpan.FromSeconds(5));
        var token = deadline.Token;
        try
        {
            return await Task.Run(() => PerformStored(null, request, token), token)
                .WaitAsync(token).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (!cancellation.IsCancellationRequested)
        {
            throw new TimeoutException("The private file edit timed out. Its result is unknown.");
        }
    }

    private string PerformStored(Guid? openId, string request, CancellationToken cancellation)
    {
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(Volatile.Read(ref disposed), this);
            cancellation.ThrowIfCancellationRequested();
            if (openId is { } id)
            {
                var register = RegisterPreview ?? throw new InvalidOperationException("No file preview registry.");
                var path = (storage ??= OpenDatabase(storageDirectory)).StoredFilePath(origin, id.ToString());
                return JsonSerializer.Serialize(JsonSerializer.Serialize(register(path)));
            }
            return JsonSerializer.Serialize((storage ??= OpenDatabase(storageDirectory))
                .FileOperation(origin, DocumentId, request));
        }
    }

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
