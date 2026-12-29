using System.Buffers.Binary;
using System.Collections.Frozen;
using System.Text.Encodings.Web;
using System.Text.Json;

namespace Actrium.Windows;

internal sealed record ActrGuestPermissionSnapshot(int Revision, IReadOnlyDictionary<string, string> Grants)
{
    public static ActrGuestPermissionSnapshot Empty { get; } = new(1, FrozenDictionary<string, string>.Empty);
}

internal sealed record ActrRendererReply(object? Value, IDisposable Lifetime) : IDisposable
{
    public void Dispose() => Lifetime.Dispose();
}

internal static class ActrRendererProtocol
{
    public const int MaximumMessageBytes = 128 * 1024 * 1024;
    public const int MaximumRendererReplyBytes = 12 * 1024 * 1024;

    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
    {
        Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
    };

    public static Task WriteAsync<T>(Stream stream, T message, CancellationToken cancellation = default) =>
        WriteFrameAsync(stream, Encode(message), cancellation);

    internal static byte[] Encode<T>(T message)
    {
        var data = JsonSerializer.SerializeToUtf8Bytes(message, Json);
        ValidateLength(data.Length, MaximumMessageBytes);
        return data;
    }

    internal static async Task WriteFrameAsync(Stream stream, byte[] data, CancellationToken cancellation,
        Action? resetWriteDeadline = null)
    {
        var length = new byte[sizeof(int)];
        BinaryPrimitives.WriteInt32LittleEndian(length, data.Length);
        resetWriteDeadline?.Invoke();
        await stream.WriteAsync(length, cancellation).ConfigureAwait(false);
        // A large frame may take longer than one stall interval while still making progress.
        const int chunkSize = 64 * 1024;
        for (var offset = 0; offset < data.Length; offset += chunkSize)
        {
            resetWriteDeadline?.Invoke();
            var chunk = data.AsMemory(offset, Math.Min(chunkSize, data.Length - offset));
            await stream.WriteAsync(chunk, cancellation).ConfigureAwait(false);
        }
        resetWriteDeadline?.Invoke();
        await stream.FlushAsync(cancellation).ConfigureAwait(false);
    }

    public static async Task<JsonDocument?> ReadAsync(Stream stream, CancellationToken cancellation = default,
        int maximumBytes = MaximumMessageBytes)
    {
        var header = new byte[sizeof(int)];
        if (await stream.ReadAsync(header.AsMemory(0, 1), cancellation).ConfigureAwait(false) == 0)
            return null;
        await stream.ReadExactlyAsync(header.AsMemory(1), cancellation).ConfigureAwait(false);
        var length = BinaryPrimitives.ReadInt32LittleEndian(header);
        ValidateLength(length, maximumBytes);
        var payload = new byte[length];
        await stream.ReadExactlyAsync(payload, cancellation).ConfigureAwait(false);
        return JsonDocument.Parse(payload);
    }

    private static void ValidateLength(int length, int maximumBytes)
    {
        if (length <= 0 || length > maximumBytes)
            throw new InvalidDataException("The ACTR renderer message has an invalid length.");
    }
}
