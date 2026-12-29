using Actrium.Windows;
using Microsoft.Data.Sqlite;

internal static class ActrGuestPermissionTests
{
    private const string Clipboard = "host:clipboard.writeText";
    private const string Import = "host:file-import.pick";
    private const string Export = "host:file-export.save";
    private static readonly ActrGuestPermissionSubject Subject = new(
        "publisher:verified-id", "example/guest@1.0.0", "package-digest", "guest@realm.example");

    public static async Task RunAsync()
    {
        using var directory = new TemporaryDirectory();
        var database = Path.Combine(directory.Path, "capability-grants.db");
        var first = Open(database);
        var empty = first.ReadSnapshot();
        var session = first.Decide(Clipboard, ActrGuestPermissionChoice.AllowForSession);
        Equal("granted", session.Grants.GetValueOrDefault(Clipboard));
        Equal(null, empty.Grants.GetValueOrDefault(Clipboard));
        Equal(null, Open(database).ReadSnapshot().Grants.GetValueOrDefault(Clipboard));
        Equal(session.Revision, first.ReadSnapshot().Revision);

        var olderSession = Open(database);
        olderSession.Decide(Export, ActrGuestPermissionChoice.AllowForSession);
        first.Decide(Import, ActrGuestPermissionChoice.AlwaysAllow);
        var denied = first.Decide(Export, ActrGuestPermissionChoice.Deny);
        Equal("denied", denied.Grants.GetValueOrDefault(Export));
        Equal("denied", olderSession.ReadSnapshot().Grants.GetValueOrDefault(Export));
        Equal("denied", olderSession.Decide(Export, ActrGuestPermissionChoice.AlwaysAllow).Grants.GetValueOrDefault(Export));
        using var transport = new MemoryStream();
        await ActrRendererProtocol.WriteAsync(transport, denied);
        transport.Position = 0;
        using var message = await ActrRendererProtocol.ReadAsync(transport);
        Equal(denied.Revision, message!.RootElement.GetProperty("revision").GetInt32());
        Equal("denied", message.RootElement.GetProperty("grants").GetProperty(Export).GetString());

        VerifyReopened(database);
        VerifyPrivateWindow(database);
        VerifyWriteFailure(directory.Path);
        VerifyReset(database);
        VerifyReadFailure(Path.Combine(directory.Path, "unavailable.db"));
        VerifyPeerUpdates(Path.Combine(directory.Path, "peer-updates.db"));
    }

    private static void VerifyReopened(string database)
    {
        var grants = Open(database).ReadSnapshot().Grants;
        Equal(null, grants.GetValueOrDefault(Clipboard));
        Equal("granted", grants.GetValueOrDefault(Import));
        Equal("denied", grants.GetValueOrDefault(Export));
        Equal(0, Open(database, Subject with { Publisher = "publisher:other" }).ReadSnapshot().Grants.Count);
        Equal(0, Open(database, Subject with { ActorType = "example/other@1.0.0" }).ReadSnapshot().Grants.Count);
        Equal(0, Open(database, Subject with { PackageDigest = "other-digest" }).ReadSnapshot().Grants.Count);
        Equal(0, Open(database, Subject with { Realm = "other@realm.example" }).ReadSnapshot().Grants.Count);

        var restricted = new ActrGuestPermissions(database, Subject, capability => capability == Clipboard);
        Equal(0, restricted.ReadSnapshot().Grants.Count);
        Throws<InvalidOperationException>(() => restricted.Decide(Import, ActrGuestPermissionChoice.AlwaysAllow));
    }

    private static void VerifyPrivateWindow(string database)
    {
        var session = Open(null);
        Equal(0, session.ReadSnapshot().Grants.Count);
        Equal("denied", session.Decide(Clipboard, ActrGuestPermissionChoice.Deny).Grants.GetValueOrDefault(Clipboard));
        Throws<InvalidOperationException>(() => session.Decide(Import, ActrGuestPermissionChoice.AlwaysAllow));
        Equal(0, Open(null).ReadSnapshot().Grants.Count);
        Equal(null, Open(database).ReadSnapshot().Grants.GetValueOrDefault(Clipboard));
    }

    private static void VerifyWriteFailure(string parent)
    {
        var blocked = Open(Path.Combine(parent, "blocked.db"));
        Directory.CreateDirectory(Path.Combine(parent, "blocked.db"));
        Throws<IOException>(() => blocked.Decide(Clipboard, ActrGuestPermissionChoice.AlwaysAllow));
        Directory.Delete(Path.Combine(parent, "blocked.db"));
        Equal(null, blocked.ReadSnapshot().Grants.GetValueOrDefault(Clipboard));
    }

    private static void VerifyReset(string database)
    {
        var otherSubject = Subject with { Realm = "other@realm.example" };
        Open(database, otherSubject).Decide(Export, ActrGuestPermissionChoice.Deny);
        var session = Open(database);
        var before = session.Decide(Clipboard, ActrGuestPermissionChoice.AllowForSession);
        var updates = new List<ActrGuestPermissionSnapshot>();
        session.SnapshotChanged += updates.Add;
        session.Reset();
        var reset = session.CurrentSnapshot;
        Equal(0, reset.Grants.Count);
        Equal(true, reset.Revision > before.Revision);
        Equal(reset, updates.Single());
        Equal(0, Open(database).ReadSnapshot().Grants.Count);
        Equal("denied", Open(database, otherSubject).ReadSnapshot().Grants.GetValueOrDefault(Export));
        Equal("granted", session.Decide(Export, ActrGuestPermissionChoice.AlwaysAllow).Grants.GetValueOrDefault(Export));
    }

    private static void VerifyReadFailure(string database)
    {
        var session = Open(database);
        session.Decide(Clipboard, ActrGuestPermissionChoice.AllowForSession);
        session.Decide(Import, ActrGuestPermissionChoice.AlwaysAllow);
        session.Decide(Export, ActrGuestPermissionChoice.Deny);
        var savedDatabase = database + ".saved";
        File.Move(database, savedDatabase);
        File.WriteAllText(database, "An invalid SQLite database");

        var updates = new List<ActrGuestPermissionSnapshot>();
        session.SnapshotChanged += updates.Add;
        var unavailable = session.ReadForAccess();
        Equal(true, unavailable.DatabaseError?.InnerException is SqliteException);
        Equal("granted", unavailable.Snapshot.Grants.GetValueOrDefault(Clipboard));
        Equal(null, unavailable.Snapshot.Grants.GetValueOrDefault(Import));
        Equal("denied", unavailable.Snapshot.Grants.GetValueOrDefault(Export));
        Equal("denied", session.Decide(Export, ActrGuestPermissionChoice.AllowForSession).Grants.GetValueOrDefault(Export));
        Equal("denied", session.Decide(Import, ActrGuestPermissionChoice.DenyForSession).Grants.GetValueOrDefault(Import));
        Equal(2, updates.Count);
        Equal(null, updates[0].Grants.GetValueOrDefault(Import));
        Equal("denied", updates[1].Grants.GetValueOrDefault(Import));
        Throws<IOException>(() => session.Reset());
        Equal("granted", session.ReadSnapshot().Grants.GetValueOrDefault(Clipboard));

        var fresh = Open(database);
        Equal(0, fresh.ReadForAccess().Snapshot.Grants.Count);
        Equal("granted", fresh.Decide(Clipboard, ActrGuestPermissionChoice.AllowForSession).Grants.GetValueOrDefault(Clipboard));
        File.Move(savedDatabase, database, overwrite: true);
        Equal(null, fresh.ReadForAccess().DatabaseError);
        Equal("denied", session.ReadSnapshot().Grants.GetValueOrDefault(Import));
        Equal("granted", fresh.ReadSnapshot().Grants.GetValueOrDefault(Import));
        Equal("denied", fresh.ReadSnapshot().Grants.GetValueOrDefault(Export));
    }

    private static void VerifyPeerUpdates(string database)
    {
        var first = Open(database);
        var second = Open(database);
        var opening = first.Decide(Clipboard, ActrGuestPermissionChoice.AllowForSession);
        var updates = new List<ActrGuestPermissionSnapshot>();
        first.SnapshotChanged += updates.Add;
        second.DurableDecisionsChanged += decisions =>
        {
            // The saved decision should reach the already open tab without another database read.
            var unavailable = database + ".unavailable";
            File.Move(database, unavailable);
            try { first.ApplyDurableDecisions(decisions); }
            finally { File.Move(unavailable, database); }
        };

        second.Decide(Clipboard, ActrGuestPermissionChoice.AllowForSession);
        Equal(0, updates.Count);
        second.Decide(Clipboard, ActrGuestPermissionChoice.Deny);

        var denied = updates.Single();
        Equal("granted", opening.Grants.GetValueOrDefault(Clipboard));
        Equal("denied", denied.Grants.GetValueOrDefault(Clipboard));
        Equal(true, denied.Revision > opening.Revision);
        Equal(denied, first.CurrentSnapshot);
    }

    private static ActrGuestPermissions Open(string? database, ActrGuestPermissionSubject? subject = null) =>
        new(database, subject ?? Subject, capability => capability is Clipboard or Import or Export);

    private static void Throws<T>(Action action) where T : Exception
    {
        try { action(); }
        catch (T) { return; }
        throw new InvalidOperationException($"Expected {typeof(T).Name}.");
    }

    private static void Equal<T>(T expected, T actual)
    {
        if (!EqualityComparer<T>.Default.Equals(expected, actual))
            throw new InvalidOperationException($"Expected {expected}, saw {actual}.");
    }

    private sealed class TemporaryDirectory : IDisposable
    {
        public string Path { get; } = Directory.CreateTempSubdirectory("actrium-guest-permissions-").FullName;

        public void Dispose() => Directory.Delete(Path, recursive: true);
    }
}
