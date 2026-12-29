using System.Net;
using System.Text.Json;

namespace Actrium.Windows;

internal static class BrowserActrErrorPolicy
{
    private static readonly IReadOnlyDictionary<string, ActrErrorCopy> Copy = LoadCopy();

    public static string KnownCode(string? code, string fallback = ActrOpenFailure.Unknown) =>
        code is not null && (Copy.ContainsKey(code) || DiagnosticLog.IsTabId(code)) ? code : fallback;

    public static string Title(string code) => GetCopy(code).Title;

    private static ActrErrorCopy GetCopy(string code) => DiagnosticLog.IsTabId(code)
        ? new ActrErrorCopy("App temporarily unavailable", "Please try again later.")
        : Copy[KnownCode(code)];

    public static string BuildErrorDocument(string code)
    {
        code = KnownCode(code);
        var copy = GetCopy(code);
        return BrowserNavigationErrorPolicy.BuildDocument(
            copy.Title, copy.Message, $"<p><code>{WebUtility.HtmlEncode(code)}</code></p>");
    }

    private static Dictionary<string, ActrErrorCopy> LoadCopy()
    {
        using var stream = typeof(BrowserActrErrorPolicy).Assembly.GetManifestResourceStream("ActrErrorCopy.json")
            ?? throw new InvalidOperationException("The ACTR error copy resource is missing.");
        return JsonSerializer.Deserialize<Dictionary<string, ActrErrorCopy>>(stream, new JsonSerializerOptions(JsonSerializerDefaults.Web))
            ?? throw new InvalidOperationException("The ACTR error copy resource is empty.");
    }

    private sealed record ActrErrorCopy(string Title, string Message);
}
