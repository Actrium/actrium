#if ACTRIUM_CORE_BINDINGS
using System.Diagnostics;
using System.Text.Json;
using uniffi.actrium_core;

namespace Actrium.Windows;

internal static class ActrReferenceEdit
{
    internal static readonly TimeSpan Timeout = TimeSpan.FromMinutes(10);

    internal static async Task<string> SaveAsync(ActrFileReferences.Lease file, string request,
        Stopwatch started, CancellationToken cancellation, Action requireAccess)
    {
        string? stage = null;
        try
        {
            // Keep the UI free during streaming. Resume on the UI thread for the final grant check and commit.
            var count = await Task.Run(() =>
            {
                using var guard = file.LockEditPath(out var source);
                stage = Path.Combine(Path.GetDirectoryName(source)!, $".actrium-{Guid.NewGuid():N}.tmp");
                var remaining = (long)Timeout.TotalMilliseconds - started.ElapsedMilliseconds;
                cancellation.ThrowIfCancellationRequested();
                if (remaining <= 0) throw new TimeoutException("The original file edit expired before saving.");
                return ActriumCoreMethods.StageReferenceText(source, stage, request, (ulong)remaining);
            }, cancellation);
            requireAccess();
            var saved = file.Commit(stage!, cancellation);
            stage = null;
            var result = new Dictionary<string, object>
            {
                ["fileId"] = saved.FileId, ["version"] = saved.Version, ["name"] = saved.Name,
                ["size"] = saved.Size, ["type"] = saved.Type,
            };
            if (count > 0) result["replacements"] = count;
            return JsonSerializer.Serialize(result);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            throw new IOException("The original file could not be saved. Check access and select it again.", error);
        }
        finally
        {
            if (stage is not null) Cleanup(stage);
        }
    }

    private static void Cleanup(string path)
    {
        try { File.Delete(path); }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            Trace.TraceWarning("Could not remove the original file edit stage ({0}).", error.HResult);
        }
    }
}
#endif
