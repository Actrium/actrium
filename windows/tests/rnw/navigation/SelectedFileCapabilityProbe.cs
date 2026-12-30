extern alias host;
using host::Actrium.Windows;
using System.Text.Json;

internal static class SelectedFileCapabilityProbe
{
    public static async Task RunAsync(Form form, string profile)
    {
        var path = Path.Combine(profile, "file-access-probe.txt");
        await File.WriteAllTextAsync(path, "Selected file");
        await VerifyOperationAsync(form, profile, path, "host:file-import.openPreview", "image", "thumbnail");
        await VerifyOperationAsync(form, profile, path, "host:file-import.thumbnail", "thumbnail", "image");
        await VerifyOperationAsync(form, profile, path, "host:file-import.thumbnail", "thumbnail", "preview");
        await VerifyOperationAsync(form, profile, path, "host:file-import.thumbnail", "thumbnail", "external");
        await VerifyOperationAsync(form, profile, path, "host:file-import.thumbnail", "thumbnail", "pdfPage");
        await VerifyOperationAsync(form, profile, path, "host:file-import.thumbnail", "thumbnail", "video");
        Console.WriteLine("[ok] Windows Host requires the signed manifest capability for previews and thumbnails");
    }

    private static async Task VerifyOperationAsync(Form form, string profile, string path,
        string capability, string allowed, string denied)
    {
        using var package = new VerifiedActrLaunch("probe", "File capability probe", "", "", "", "", "", "",
            [capability], null, "", null, "");
        var permissions = ActrWindowsHost.CreatePermissions(package, null, null, null);
        using var browser = new ActrWindowsHost(form, form, package, profile, () => true, _ => { }, permissions);
        var fileId = browser.FileReferences.Select([path]).Single().FileId;
        Task<object?> Access(string operation) => browser.ReceiveAsync("file.access",
            JsonSerializer.SerializeToElement(new { operation, fileId }), CancellationToken.None);

        try
        {
            using var response = await Access(denied) as IDisposable;
            throw new InvalidOperationException($"Undeclared {denied} operation succeeded.");
        }
        catch (InvalidOperationException error) when (error.Message.Contains("not declared", StringComparison.Ordinal))
        {
        }

        if (capability == "host:file-import.openPreview")
        {
            var preview = JsonSerializer.SerializeToElement(await Access("preview"));
            if (preview.GetProperty("text").GetString() != "Selected file")
                throw new InvalidOperationException("Preview did not return the selected text without a picker grant.");
            await VerifyCachedPreviewOwnershipAsync(browser, fileId);
        }

        using var permitted = await Access(allowed) as IDisposable;
        if (permitted is null)
            throw new InvalidOperationException($"Declared {allowed} operation did not return a file reply.");
    }

    private static async Task VerifyCachedPreviewOwnershipAsync(ActrWindowsHost browser, Guid fileId)
    {
        var request = JsonSerializer.SerializeToElement(new { action = "preview", fileId });
        try
        {
            await browser.ReceiveAsync("file.cached", request, CancellationToken.None);
            throw new InvalidOperationException("Cached preview accepted a non-cached file ID.");
        }
        catch (FileNotFoundException)
        {
            // The cache must check ownership even when no picker grant exists.
        }
    }
}
