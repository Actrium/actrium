namespace Actrium.Windows;

internal static class BrowserPermissionPolicy
{
    public static BrowserPermissionPrompt BuildPrompt(string permissionKind, string? uri)
    {
        var permissionLabel = DescribePermission(permissionKind);
        var origin = DescribeOrigin(uri);
        return new BrowserPermissionPrompt(
            BrowserStrings.Format("permission.web.title", origin, permissionLabel),
            BrowserStrings.Format("permission.web.message", origin, permissionLabel),
            permissionLabel,
            origin);
    }

    public static string DescribePermission(string permissionKind)
    {
        return permissionKind switch
        {
            "Camera" => BrowserStrings.Get("permission.kind.camera"),
            "Microphone" => BrowserStrings.Get("permission.kind.microphone"),
            "Geolocation" => BrowserStrings.Get("permission.kind.location"),
            "Notifications" => BrowserStrings.Get("permission.kind.notifications"),
            "OtherSensors" => BrowserStrings.Get("permission.kind.sensors"),
            "ClipboardRead" => BrowserStrings.Get("permission.kind.clipboardRead"),
            "MultipleAutomaticDownloads" => BrowserStrings.Get("permission.kind.multipleDownloads"),
            "FileReadWrite" => BrowserStrings.Get("permission.kind.fileReadWrite"),
            "Autoplay" => BrowserStrings.Get("permission.kind.autoplay"),
            "LocalFonts" => BrowserStrings.Get("permission.kind.localFonts"),
            "MidiSystemExclusiveAccess" => BrowserStrings.Get("permission.kind.midi"),
            "WindowManagement" => BrowserStrings.Get("permission.kind.windowManagement"),
            "UnknownPermission" or "" => BrowserStrings.Get("permission.kind.unknown"),
            _ => SplitPascalCase(permissionKind),
        };
    }

    public static string DescribeOrigin(string? rawUri)
    {
        if (string.IsNullOrWhiteSpace(rawUri)
            || !Uri.TryCreate(rawUri, UriKind.Absolute, out var uri))
        {
            return BrowserStrings.Get("permission.origin.thisPage");
        }

        if (uri.Scheme == Uri.UriSchemeFile)
        {
            return BrowserStrings.Get("permission.origin.localFile");
        }

        if (uri.Scheme == Uri.UriSchemeHttp || uri.Scheme == Uri.UriSchemeHttps)
        {
            var port = uri.IsDefaultPort ? string.Empty : $":{uri.Port}";
            return $"{uri.Scheme}://{uri.Host}{port}";
        }

        return string.IsNullOrWhiteSpace(uri.Host)
            ? uri.Scheme
            : $"{uri.Scheme}://{uri.Host}";
    }

    private static string SplitPascalCase(string value)
    {
        if (string.IsNullOrWhiteSpace(value))
        {
            return "a browser permission";
        }

        var words = new List<string>();
        var start = 0;
        for (var index = 1; index < value.Length; index++)
        {
            if (char.IsUpper(value[index]) && !char.IsUpper(value[index - 1]))
            {
                words.Add(value[start..index]);
                start = index;
            }
        }

        words.Add(value[start..]);
        return string.Join(" ", words).ToLowerInvariant();
    }
}

internal sealed record BrowserPermissionPrompt(
    string Title,
    string Message,
    string PermissionLabel,
    string Origin);
