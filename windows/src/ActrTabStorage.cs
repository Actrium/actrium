using System.Text.Json;
#if ACTRIUM_CORE_BINDINGS
using uniffi.actrium_core;
#endif

namespace Actrium.Windows;

internal sealed class ActrTabStorage : IDisposable
{
#if ACTRIUM_CORE_BINDINGS
    private readonly object gate = new();
    private readonly string database;
    private readonly string origin;
    private readonly IReadOnlyList<string> permissions;
    private GuestLocalStorage? storage;
    private bool disposed;

    private ActrTabStorage(string database, string origin, IReadOnlyList<string> permissions)
    {
        this.database = database;
        this.origin = origin;
        this.permissions = permissions;
    }
#endif

    public string DocumentId { get; } = Guid.NewGuid().ToString("N");

    public static ActrTabStorage? Prepare(string root, string? privateRoot, VerifiedActrLaunch package, string? publisherIdentity)
    {
#if ACTRIUM_CORE_BINDINGS
        var permissions = package.RequiredCapabilities.Concat(package.OptionalCapabilities).ToArray();
        if (!permissions.Any(value => value == "host:local-storage"
            || value.StartsWith("host:local-storage.", StringComparison.Ordinal)))
            return null;
        var program = package.ActorType[..package.ActorType.LastIndexOf('@')];
        var origin = $"signed:{package.SigningPublicKey}:{program}";
        var database = DatabasePath(privateRoot ?? root);
        if (publisherIdentity is not null && privateRoot is null)
        {
            try
            {
                using var resolver = new GuestLocalStorage(database);
                origin = resolver.ResolveSignedOrigin(origin, publisherIdentity, null);
            }
            catch (GuestLocalStorageException error)
            {
                throw new InvalidDataException("The application storage could not be prepared for the verified Publisher.", error);
            }
        }
        else if (publisherIdentity is not null)
        {
            origin = $"publisher:{publisherIdentity}:{program}";
        }
        return new ActrTabStorage(database, origin, permissions);
#else
        return null;
#endif
    }

    public string Perform(JsonElement payload)
    {
#if ACTRIUM_CORE_BINDINGS
        var documentId = payload.GetProperty("documentId").GetString();
        var operation = payload.GetProperty("operation").GetString();
        if (documentId != DocumentId || string.IsNullOrEmpty(operation)
            || !(permissions.Contains("host:local-storage") || permissions.Contains("host:local-storage." + operation)))
            throw new InvalidOperationException("The ACTR storage operation is outside this document's permissions.");

        using var input = JsonDocument.Parse(payload.GetProperty("inputJson").GetString()!);
        var arguments = input.RootElement;
        var key = arguments.GetProperty("key").GetString() ?? throw new InvalidDataException("Missing ACTR storage key.");
        var store = GetStorage();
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
#else
        throw new PlatformNotSupportedException("ACTR storage requires the Core bindings.");
#endif
    }

#if ACTRIUM_CORE_BINDINGS
    private GuestLocalStorage GetStorage()
    {
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(disposed, this);
            return storage ??= new GuestLocalStorage(database);
        }
    }
#endif

    public void Dispose()
    {
#if ACTRIUM_CORE_BINDINGS
        lock (gate)
        {
            disposed = true;
            storage?.Dispose();
            storage = null;
        }
#endif
    }

    private static string DatabasePath(string root)
    {
        var directory = Path.Combine(root, "actr");
        Directory.CreateDirectory(directory);
        return Path.Combine(directory, "guest-storage.db");
    }
}
