using System.Collections.Frozen;
using Microsoft.Data.Sqlite;

namespace Actrium.Windows;

internal enum ActrGuestPermissionChoice
{
    AllowForSession,
    AlwaysAllow,
    Deny,
}

internal sealed record ActrGuestPermissionSubject(string Publisher, string ActorType, string PackageDigest, string Realm);

internal sealed class ActrGuestPermissions(
    string? databasePath, ActrGuestPermissionSubject subject, Func<string, bool> canRequest)
{
    private const string SubjectFilter =
        "publisher = $publisher AND actor_type = $actor_type AND package_digest = $package_digest AND realm = $realm";

    private readonly Dictionary<string, string> sessionGrants = new(StringComparer.Ordinal);
    private ActrGuestPermissionSnapshot snapshot = ActrGuestPermissionSnapshot.Empty;

    public bool CanPersist => databasePath is not null;

    public ActrGuestPermissionSnapshot ReadSnapshot() => UpdateSnapshot(ReadPersistedGrants());

    public ActrGuestPermissionSnapshot Decide(string capability, ActrGuestPermissionChoice choice)
    {
        if (!canRequest(capability))
            throw new InvalidOperationException("This ACTR Guest cannot request the capability.");
        var effect = choice switch
        {
            ActrGuestPermissionChoice.AllowForSession or ActrGuestPermissionChoice.AlwaysAllow => "granted",
            ActrGuestPermissionChoice.Deny => "denied",
            _ => throw new ArgumentOutOfRangeException(nameof(choice)),
        };
        if (CanPersist && choice != ActrGuestPermissionChoice.AllowForSession)
            return UpdateSnapshot(UseDatabase(connection => SaveGrant(connection, capability, effect)));
        if (choice == ActrGuestPermissionChoice.AlwaysAllow)
            throw new InvalidOperationException("This ACTR Guest session cannot persist permission decisions.");

        var grants = ReadPersistedGrants();
        sessionGrants[capability] = effect;
        return UpdateSnapshot(grants);
    }

    private ActrGuestPermissionSnapshot UpdateSnapshot(Dictionary<string, string> grants)
    {
        foreach (var (capability, effect) in sessionGrants)
            grants.TryAdd(capability, effect);
        if (grants.Count != snapshot.Grants.Count ||
            grants.Any(grant => snapshot.Grants.GetValueOrDefault(grant.Key) != grant.Value))
        {
            snapshot = new ActrGuestPermissionSnapshot(snapshot.Revision + 1, grants.ToFrozenDictionary(StringComparer.Ordinal));
        }
        return snapshot;
    }

    private Dictionary<string, string> ReadPersistedGrants() => CanPersist
        ? UseDatabase(connection => ReadGrants(connection, null))
        : new Dictionary<string, string>(StringComparer.Ordinal);

    private Dictionary<string, string> ReadGrants(SqliteConnection connection, SqliteTransaction? transaction)
    {
        using var command = CreateSubjectCommand(connection, transaction,
            "SELECT capability, effect FROM capability_grants WHERE " + SubjectFilter);
        using var reader = command.ExecuteReader();
        var grants = new Dictionary<string, string>(StringComparer.Ordinal);
        while (reader.Read())
        {
            var capability = reader.GetString(0);
            var effect = reader.GetString(1);
            if (canRequest(capability) && effect is "granted" or "denied")
                grants.Add(capability, effect);
        }
        return grants;
    }

    private Dictionary<string, string> SaveGrant(SqliteConnection connection, string capability, string effect)
    {
        using var transaction = connection.BeginTransaction();
        using var command = CreateSubjectCommand(connection, transaction, """
            INSERT INTO capability_grants (publisher, actor_type, package_digest, realm, capability, effect)
            VALUES ($publisher, $actor_type, $package_digest, $realm, $capability, $effect)
            ON CONFLICT(publisher, actor_type, package_digest, realm, capability) DO NOTHING
            """);
        // A decision already saved by another open tab takes precedence.
        command.Parameters.AddWithValue("$capability", capability);
        command.Parameters.AddWithValue("$effect", effect);
        command.ExecuteNonQuery();
        var grants = ReadGrants(connection, transaction);
        transaction.Commit();
        return grants;
    }

    private SqliteCommand CreateSubjectCommand(SqliteConnection connection, SqliteTransaction? transaction, string sql)
    {
        var command = connection.CreateCommand();
        command.Transaction = transaction;
        command.CommandText = sql;
        command.Parameters.AddWithValue("$publisher", subject.Publisher);
        command.Parameters.AddWithValue("$actor_type", subject.ActorType);
        command.Parameters.AddWithValue("$package_digest", subject.PackageDigest);
        command.Parameters.AddWithValue("$realm", subject.Realm);
        return command;
    }

    private T UseDatabase<T>(Func<SqliteConnection, T> operation)
    {
        try
        {
            var path = databasePath!;
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            using var connection = new SqliteConnection(new SqliteConnectionStringBuilder
            {
                DataSource = path,
                DefaultTimeout = 3,
                Pooling = false,
            }.ToString());
            connection.Open();
            using var schema = connection.CreateCommand();
            schema.CommandText = """
                CREATE TABLE IF NOT EXISTS capability_grants (
                    publisher TEXT NOT NULL,
                    actor_type TEXT NOT NULL,
                    package_digest TEXT NOT NULL,
                    realm TEXT NOT NULL,
                    capability TEXT NOT NULL,
                    effect TEXT NOT NULL CHECK(effect IN ('granted', 'denied')),
                    PRIMARY KEY (publisher, actor_type, package_digest, realm, capability)
                )
                """;
            schema.ExecuteNonQuery();
            return operation(connection);
        }
        catch (Exception error) when (error is SqliteException or IOException or UnauthorizedAccessException)
        {
            throw new IOException("The ACTR Guest permission database could not be accessed.", error);
        }
    }
}
