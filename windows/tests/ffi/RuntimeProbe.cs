#if ACTR_RUNTIME_BINDINGS
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using uniffi.actr;
using uniffi.actrium_core;
using Runtime = uniffi.actr.ActrMethods;

internal static class RuntimeProbe
{
    public static async Task RunAsync(byte[] archive, byte[] key, RealmProfileInfo profile)
    {
        var serviceType = Runtime.VerifyRealmFront(archive, key, profile.packageType, profile.serviceType);
        CoreProbe.Equal("echo", serviceType.Name);
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        using var issuer = new TcpListener(IPAddress.Loopback, 0);
        issuer.Start();
        var port = ((IPEndPoint)issuer.LocalEndpoint).Port;
        using var signer = new ProbeSigner();
        using var membership = new RealmMembership(
            profile.realmName, profile.providerId, $"http://127.0.0.1:{port}", signer, true);
        var request = ReplyAsync(issuer, timeout.Token);
        var members = await membership.Members().WaitAsync(timeout.Token);
        using var body = JsonDocument.Parse(members);
        CoreProbe.Equal(0, body.RootElement.GetProperty("members").GetArrayLength());
        CoreProbe.Equal("list_members", await request);
        CoreProbe.Equal(1, signer.PublicKeyCalls);
        CoreProbe.Equal(1, signer.SignCalls);

        var missingPath = Path.Combine(Path.GetTempPath(), $"actrium-probe-{Guid.NewGuid():N}.toml");
        try
        {
            using var node = await ActrNode.NewFromFrontWithMembership(
                missingPath, archive, serviceType, membership, null).WaitAsync(timeout.Token);
        }
        catch (ActrException.Config)
        {
            Console.WriteLine("[ok] libactr Front verification, signer callback, membership and async node error");
            return;
        }
        throw new InvalidOperationException("Expected node construction to reject the missing runtime config.");
    }

    private static async Task<string?> ReplyAsync(TcpListener listener, CancellationToken cancellation)
    {
        using var client = await listener.AcceptTcpClientAsync(cancellation);
        using var stream = client.GetStream();
        using var reader = new StreamReader(stream, Encoding.UTF8);
        CoreProbe.Equal("POST /membership HTTP/1.1", await reader.ReadLineAsync(cancellation));
        int? length = null;
        for (var line = await reader.ReadLineAsync(cancellation); !string.IsNullOrEmpty(line);
             line = await reader.ReadLineAsync(cancellation))
        {
            if (line.StartsWith("content-length:", StringComparison.OrdinalIgnoreCase))
                length = int.Parse(line.AsSpan("content-length:".Length).Trim());
        }
        if (length is not (> 0 and <= 16384))
            throw new InvalidDataException("The test Issuer expected a bounded request body.");

        var content = new char[length.Value];
        CoreProbe.Equal(content.Length, await reader.ReadBlockAsync(content, cancellation));
        using var request = JsonDocument.Parse(content);
        const string response = "{\"members\":[]}";
        var reply = Encoding.ASCII.GetBytes(
            $"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {response.Length}\r\nConnection: close\r\n\r\n{response}");
        await stream.WriteAsync(reply, cancellation);
        return request.RootElement.GetProperty("op").GetString();
    }

    private sealed class ProbeSigner : RealmClientSigner, IDisposable
    {
        private readonly byte[] seed = Runtime.RealmKeyGenerateSeed();
        private int publicKeyCalls;
        private int signCalls;

        public int PublicKeyCalls => Volatile.Read(ref publicKeyCalls);
        public int SignCalls => Volatile.Read(ref signCalls);

        public byte[] PublicKey()
        {
            Interlocked.Increment(ref publicKeyCalls);
            return Runtime.RealmKeyPublic(seed);
        }

        public byte[] Sign(byte[] payload)
        {
            Interlocked.Increment(ref signCalls);
            return Runtime.RealmKeySign(seed, payload);
        }

        public void Dispose() => CryptographicOperations.ZeroMemory(seed);
    }
}
#endif
