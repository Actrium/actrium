using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;

namespace Actrium.Windows;

internal static class DiagnosticLog
{
    private const int Limit = 10 * 1024 * 1024;
    private static readonly string DirectoryPath = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Actrium", "Diagnostics");
    private static readonly string FilePath = Path.Combine(DirectoryPath, "errors.jsonl");
    private static readonly object Gate = new();
    private static Task pending = Task.CompletedTask;

    public static bool IsTabId(string? value) => value != null && Regex.IsMatch(value, @"\ATAB_00[12]_[A-F0-9]{8}\z");

    public static string Record(string code, string? address, string cause)
    {
        var prefix = code == ActrOpenFailure.GuestCrashed ? "TAB_002_" : "TAB_001_";
        var id = prefix + Guid.NewGuid().ToString("N")[..8].ToUpperInvariant();
        Save(Line(id, "native", code, address, cause));
        return id;
    }

    public static string RendererLine(JsonElement payload, string address)
    {
        var id = payload.GetProperty("errorId").GetString();
        var source = payload.GetProperty("source").GetString();
        var code = payload.GetProperty("code").GetString();
        if (id == null || (!IsTabId(id) && !Regex.IsMatch(id, @"\ASVC_00[12]_[A-F0-9]{8}\z"))
            || source is not ("renderer" or "keel-host") || code == null || !Regex.IsMatch(code, @"\A[a-zA-Z0-9_.-]{1,80}\z"))
            throw new InvalidDataException("Invalid renderer error report.");
        return Line(id, source, code, address, payload.GetProperty("message").GetString() ?? "");
    }

    private static string Line(string errorId, string source, string code, string? address, string cause)
    {
        var tabUrl = "";
        if (Uri.TryCreate(address, UriKind.Absolute, out var uri))
        {
            if (uri.Scheme is "actr" or "http" or "https")
                tabUrl = $"{uri.Scheme}://{uri.Host}{uri.AbsolutePath}";
            else if (uri.IsFile)
                tabUrl = "file:///" + Path.GetFileName(uri.LocalPath);
        }
        var message = Regex.Replace(cause[..Math.Min(cause.Length, 2048)],
            @"(?i)(?:https?|actr|file|wss?)://\S+|ri_\S+|[a-z0-9+/=_-]{48,}|(?:authorization|bearer|cookie|password|secret|token|invite|api[_-]?key|payloadBase64).*",
            "[redacted]");
        return JsonSerializer.Serialize(new {
            errorId, source, code, message, tabUrl = tabUrl[..Math.Min(tabUrl.Length, 512)],
            timestamp = DateTimeOffset.UtcNow, platform = "Windows", osVersion = Environment.OSVersion.VersionString,
            appVersion = typeof(DiagnosticLog).Assembly.GetName().Version?.ToString()
        }) + "\n";
    }

    public static void Save(string line)
    {
        lock (Gate)
            pending = pending.ContinueWith(_ =>
            {
                try
                {
                    Directory.CreateDirectory(DirectoryPath);
                    var file = new FileInfo(FilePath);
                    var length = Encoding.UTF8.GetByteCount(line);
                    if (file.Exists && (file.Length + length > Limit || file.LastWriteTimeUtc.Date != DateTime.UtcNow.Date))
                        Compact(Limit * 9 / 10);
                    File.AppendAllText(FilePath, line);
                }
                catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
                {
                    Trace.TraceError("Could not save error report ({0}).", error.GetType().Name);
                }
            }, TaskScheduler.Default);
    }

    public static Task ExportAsync(string destination)
    {
        lock (Gate)
            return pending = pending.ContinueWith(_ =>
            {
                if (Path.GetFullPath(destination).Equals(FilePath, StringComparison.OrdinalIgnoreCase))
                    throw new IOException("Choose a different export location.");
                if (File.Exists(FilePath))
                {
                    Compact(Limit);
                    File.Copy(FilePath, destination, overwrite: true);
                }
                else
                    File.WriteAllText(destination, "");
            }, TaskScheduler.Default);
    }

    private static void Compact(int limit)
    {
        var cutoff = DateTimeOffset.UtcNow.AddDays(-7);
        var kept = new Stack<string>();
        foreach (var line in File.ReadLines(FilePath).Reverse())
        {
            limit -= Encoding.UTF8.GetByteCount(line) + 1;
            if (limit < 0) break;
            using var item = JsonDocument.Parse(line);
            if (item.RootElement.GetProperty("timestamp").GetDateTimeOffset() >= cutoff)
                kept.Push(line);
        }
        var temp = FilePath + ".tmp";
        File.WriteAllText(temp, string.Concat(kept.Select(line => line + "\n")));
        File.Move(temp, FilePath, overwrite: true);
    }
}
