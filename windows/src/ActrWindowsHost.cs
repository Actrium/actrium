using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace Actrium.Windows;

internal sealed class ActrWindowsHost(
    Form owner, Control surface, VerifiedActrLaunch package, string profile, Func<bool> isActive,
    Action<string> setTitle, ActrGuestPermissions permissions) : IDisposable
{
    private static readonly Dictionary<string, string> PermissionLabels = new()
    {
        ["host:clipboard.writeText"] = "permission.guest.clipboardWrite",
        ["host:file-reference.write"] = "permission.guest.referenceWrite",
        ["host:file-import.pick"] = "permission.guest.fileImportPick",
        ["host:file-export.save"] = "permission.guest.fileExportSave",
    };
    private readonly SynchronizationContext ui = SynchronizationContext.Current
        ?? throw new InvalidOperationException("The Windows Host requires the browser UI thread.");
    private readonly ActrWindowsFiles files = new(owner, profile);
    private ActrVideoPreview? video;
    private GuestMenuHandle? menu;
    private bool prompting;
    private bool disposed;
    public ActrFileReferences FileReferences => files.References;

    public static ActrGuestPermissions CreatePermissions(
        VerifiedActrLaunch package, string? root, string? publisherIdentity, string? realmName)
    {
        var publisher = publisherIdentity is null ? $"signed:{package.SigningPublicKey}" : $"publisher:{publisherIdentity}";
        var subject = new ActrGuestPermissionSubject(publisher, package.ActorType, package.Digest, realmName ?? "");
        var database = root is not null && PermissionLabels.Keys.Any(capability => Declares(package, capability))
            ? Path.Combine(root, "actr", "capability-grants.db")
            : null;
        return new ActrGuestPermissions(database, subject,
            capability => PermissionLabels.ContainsKey(capability) && Declares(package, capability));
    }

    public bool Handles(string? method) => method is "permission.request" or "clipboard.write" or "menu.show"
        or "file.pick" or "file.cached" or "file.access" or "file.save" or "asset.image" or "tab.title";

    public Task<object?> ReceiveAsync(string method, JsonElement input, CancellationToken cancellation) => method switch
    {
        "asset.image" => ReadImageAsync(input, cancellation),
        "file.access" => AccessFileAsync(input, cancellation),
        _ => OnUiAsync(() => DispatchAsync(method, input, cancellation), cancellation),
    };

    private async Task<object?> DispatchAsync(string method, JsonElement input, CancellationToken cancellation)
    {
        ObjectDisposedException.ThrowIf(disposed, this);
        if (method == "tab.title")
        {
            RequireCapability("host:tab.setTitle");
            var title = ReadString(input, "title", 256, allowEmpty: true);
            if (Encoding.UTF8.GetByteCount(title) > 256 || title.Any(char.IsControl))
                throw new InvalidDataException("The ACTR tab title is invalid.");
            setTitle(title);
            return null;
        }
        // Cleanup is scoped to this renderer and must remain possible after focus or grant loss.
        if (method == "file.save" && input.GetProperty("action").GetString() == "abort")
            return files.AbortExport(input);
        RequireActive();
        switch (method)
        {
            case "permission.request": return RequestGrant(input, cancellation);
            case "menu.show": return ShowMenu(input, cancellation);
            case "clipboard.write":
                RequireGrant("host:clipboard.writeText", cancellation);
                var text = ReadString(input, "text", 64 * 1024, allowEmpty: true);
                if (text.Length == 0) Clipboard.Clear();
                else Clipboard.SetText(text);
                return null;
            case "file.pick":
                RequireGrant("host:file-import.pick", cancellation);
                return await files.PickAsync(input, () => RequireActiveGrant("host:file-import.pick"), cancellation);
            case "file.cached":
                return CachedFile(input);
            case "file.save":
                RequireGrant("host:file-export.save", cancellation);
                return await files.SaveAsync(input, () =>
                {
                    RequireActiveGrant("host:file-export.save");
                    if (input.GetProperty("action").GetString() == "reference")
                        RequirePreview(ActrFileReferences.ReadId(input));
                }, cancellation);
            default: throw new InvalidDataException("Unknown Windows Host operation.");
        }
    }

    private async Task<object?> ReadImageAsync(JsonElement input, CancellationToken cancellation)
    {
        var relative = ReadString(input, "path", 1024);
        if (relative.StartsWith("./", StringComparison.Ordinal)) relative = relative[2..];
        var type = Path.GetExtension(relative).ToLowerInvariant() switch
        {
            ".png" => "png", ".jpg" or ".jpeg" => "jpeg", ".gif" => "gif", ".webp" => "webp", ".bmp" => "bmp",
            _ => throw new InvalidDataException("Unsupported ACTR image asset format."),
        };
        var entryDirectory = Path.GetDirectoryName(package.Entry) ?? "";
        var path = ActrPackageLoader.ResolveEntryPath(Path.Combine(package.ContentRoot, entryDirectory), relative);
        await using var stream = File.OpenRead(path);
        var size = stream.Length;
        if (size is <= 0 or > 7 * 1024 * 1024)
            throw new InvalidDataException("The ACTR image asset is empty or exceeds 7 MiB.");
        var bytes = new byte[(int)size];
        await stream.ReadExactlyAsync(bytes, cancellation);
        return $"data:image/{type};base64,{Convert.ToBase64String(bytes)}";
    }

    private ActrGuestPermissionSnapshot RequestGrant(JsonElement input, CancellationToken cancellation)
    {
        var capability = ReadString(input, "capability", 80);
        RequireCapability(capability);
        if (!PermissionLabels.TryGetValue(capability, out var label))
            throw new InvalidDataException("The Windows Host cannot grant this capability.");
        var access = permissions.ReadForAccess();
        if (access.Snapshot.Grants.ContainsKey(capability))
            return access.Snapshot;
        return PromptForGrant(capability, label, access.DatabaseError is not null, cancellation);
    }

    private ActrGuestPermissionSnapshot PromptForGrant(
        string capability, string label, bool databaseUnavailable, CancellationToken cancellation)
    {
        cancellation.ThrowIfCancellationRequested();
        if (prompting)
            throw new InvalidOperationException("Another ACTR permission prompt is open.");
        prompting = true;
        try
        {
            var choice = PromptForPermission(label, databaseUnavailable);
            RequireActive();
            cancellation.ThrowIfCancellationRequested();
            return permissions.Decide(capability, choice);
        }
        catch (IOException)
        {
            MessageBox.Show(
                owner,
                BrowserStrings.Get("permission.error.saveFailed"),
                BrowserStrings.Get("permission.error.caption"),
                MessageBoxButtons.OK,
                MessageBoxIcon.Error);
            throw;
        }
        finally { prompting = false; }
    }

    private ActrGuestPermissionChoice PromptForPermission(string label, bool databaseUnavailable)
    {
        var canPersist = permissions.CanPersist && !databaseUnavailable;
        var allowForSession = new TaskDialogButton(BrowserStrings.Get("permission.button.allowSession"));
        var alwaysAllow = new TaskDialogButton(BrowserStrings.Get("permission.button.alwaysAllow"));
        var deny = new TaskDialogButton(BrowserStrings.Get("permission.button.dontAllow"));
        var dialog = new TaskDialogPage
        {
            Caption = BrowserStrings.Get("permission.request.caption"),
            Heading = BrowserStrings.Format("permission.guest.heading", package.Title, BrowserStrings.Get(label)),
            Text = databaseUnavailable
                ? BrowserStrings.Get("permission.guest.bodyUnavailable")
                : canPersist
                    ? BrowserStrings.Get("permission.guest.bodyPersist")
                    : BrowserStrings.Get("permission.guest.bodySession"),
            AllowCancel = true,
            DefaultButton = deny,
        };
        dialog.Buttons.Add(allowForSession);
        if (canPersist)
            dialog.Buttons.Add(alwaysAllow);
        dialog.Buttons.Add(deny);

        var selected = TaskDialog.ShowDialog(owner, dialog);
        if (selected == allowForSession) return ActrGuestPermissionChoice.AllowForSession;
        if (selected == alwaysAllow) return ActrGuestPermissionChoice.AlwaysAllow;
        if (selected == deny)
            return canPersist ? ActrGuestPermissionChoice.Deny : ActrGuestPermissionChoice.DenyForSession;
        throw new InvalidOperationException("The ACTR permission prompt was dismissed.");
    }

    private void RequireActive()
    {
        if (disposed || !isActive())
            throw new InvalidOperationException("The Windows Host operation requires the active ACTR tab.");
    }

    private void RequireCapability(string capability)
    {
        if (!Declares(package, capability))
            throw new InvalidOperationException("This Windows Host capability was not declared by the signed Front.");
    }

    private static bool Declares(VerifiedActrLaunch package, string capability)
    {
        var separator = capability.LastIndexOf('.');
        return package.Declares(capability) || (separator >= 0 && package.Declares(capability[..separator]));
    }

    private void RequireGrant(string capability, CancellationToken? fallbackPromptCancellation = null)
    {
        RequireCapability(capability);
        var access = permissions.ReadForAccess();
        var grant = access.Snapshot.Grants.GetValueOrDefault(capability);
        if (grant is null && access.DatabaseError is not null && fallbackPromptCancellation is { } cancellation)
        {
            grant = PromptForGrant(capability, PermissionLabels[capability], databaseUnavailable: true, cancellation)
                .Grants.GetValueOrDefault(capability);
        }
        if (grant != "granted")
            throw new InvalidOperationException("This Windows Host capability was not granted for this tab.", access.DatabaseError);
    }

    private void RequireActiveGrant(string capability)
    {
        RequireActive();
        RequireGrant(capability);
    }

    private object? CachedFile(JsonElement input)
    {
        var action = ReadString(input, "action", 8);
        RequireGrant("host:file-import.pick");
        if (action == "preview") RequireCapability("host:file-import.openPreview");
        if (action == "release") RequireCapability("host:file-import.release");
        return files.Cached(action, ReadString(input, "fileId", 40));
    }

    private void RequirePreview(Guid id)
    {
        RequireActive();
        if (FileReferences.IsStored(id)) RequireCapability("host:file-storage.get");
        else RequireGrant("host:file-import.pick");
    }

#if ACTRIUM_CORE_BINDINGS
    internal async Task<string> OriginalAsync(Guid id, string action, string? grant, CancellationToken cancellation)
    {
        if (action == "forget")
        {
            FileReferences.Release(id);
            return "null";
        }
        await OnUiAsync(() =>
        {
            RequireActiveGrant("host:file-import.pick");
            return Task.FromResult<object?>(null);
        }, cancellation).ConfigureAwait(false);
        if (action != "restore") return FileReferences.OriginalGrant(id);
        var file = FileReferences.Restore(id, grant ?? throw new IOException("Select the original file again."));
        return JsonSerializer.Serialize(new {
            fileId = id, version = file.Version, name = file.Name, size = file.Size, type = file.Type
        });
    }

    private void RequireOriginalWrite(CancellationToken cancellation)
    {
        cancellation.ThrowIfCancellationRequested();
        RequireActiveGrant("host:file-import.pick");
        RequireGrant("host:file-reference.write");
    }

    internal async Task<string> EditReferenceAsync(Guid id, string request, CancellationToken cancellation)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        deadline.CancelAfter(ActrReferenceEdit.Timeout);
        var token = deadline.Token;
        var started = System.Diagnostics.Stopwatch.StartNew();
        try
        {
            var result = await OnUiAsync(async () =>
            {
                RequireOriginalWrite(token);
                using var selected = FileReferences.Acquire(id);
                return await ActrReferenceEdit.SaveAsync(selected, request, started, token, () => RequireOriginalWrite(token));
            }, token).ConfigureAwait(false);
            return JsonSerializer.Serialize((string)result!);
        }
        catch (OperationCanceledException) when (!cancellation.IsCancellationRequested)
        {
            throw new TimeoutException("The original file edit timed out. Check the file before retrying.");
        }
    }
#endif

    private async Task<object?> PreviewDocumentAsync(Guid id, bool external, JsonElement input, CancellationToken cancellation)
    {
        RequirePreview(id);
        using var selected = FileReferences.Acquire(id);
        if (!external && ActrFileReferences.IsTextDocument(selected.Name))
        {
            var index = input.TryGetProperty("offset", out var offset) ? offset.GetInt32() : 0;
            var text = await selected.ReadTextPreviewAsync(index, cancellation);
            cancellation.ThrowIfCancellationRequested();
            RequirePreview(id);
            selected.RequireCurrent();
            if (text is null || selected.PageCount == 1) return new { name = selected.Name, text };
            return new { name = selected.Name, text, pageCount = selected.PageCount, version = selected.Version };
        }
        using var guard = selected.LockPreviewPath(out var path);
        if (!ActrFileReferences.AllowsExternalPreview(path))
            throw new InvalidDataException("This file type is not supported for preview.");
        if (ActrFileReferences.IsOfficeDocument(path))
        {
            try
            {
                using var process = System.Diagnostics.Process.Start(
                    new System.Diagnostics.ProcessStartInfo(path) { UseShellExecute = true, Verb = "open" });
            }
            catch (Win32Exception error) when (error.NativeErrorCode is 1155 or 31)
            {
                throw new IOException("No application can open this document.", error);
            }
            return null;
        }

        // Use the system's restricted document launcher for allowed non-Office documents.
        var document = await global::Windows.Storage.StorageFile.GetFileFromPathAsync(path);
        cancellation.ThrowIfCancellationRequested();
        RequirePreview(id);
        selected.RequireCurrent();
        var options = new global::Windows.System.LauncherOptions { TreatAsUntrusted = true };
        if (!await global::Windows.System.Launcher.LaunchFileAsync(document, options))
            throw new IOException("No application could open this document.");
        return null;
    }

    private Task<object?> PlaceVideo(Guid fileId, JsonElement input)
    {
        if (!input.TryGetProperty("placement", out var placement) || placement.ValueKind != JsonValueKind.Object ||
            !placement.TryGetProperty("session", out var session) || !session.TryGetInt32(out int key) || key <= 0)
            throw new InvalidDataException("Invalid video preview session.");
        if (!placement.TryGetProperty("top", out var top))
        {
            if (video?.Identity.Matches(fileId, key) == true) CloseVideo();
            return Task.FromResult<object?>(null);
        }
        if (!top.TryGetDouble(out double inset) || !double.IsFinite(inset) || inset is < 52 or > 16384)
            throw new InvalidDataException("Invalid video preview placement.");
        RequirePreview(fileId);
        using var selected = FileReferences.Acquire(fileId);
        if (!ActrFileReferences.IsVideoDocument(selected.Name))
            throw new InvalidDataException("Unsupported video type.");
        CloseVideo();
        video = ActrVideoPreview.Open(surface, fileId, key, inset, selected);
        return Task.FromResult<object?>(null);
    }

    private void CloseVideo()
    {
        video?.Dispose();
        video = null;
    }

    private async Task<object?> AccessFileAsync(JsonElement input, CancellationToken cancellation)
    {
        var operation = ReadString(input, "operation", 9);
        var fileId = ActrFileReferences.ReadId(input);
        RequireCapability(operation switch
        {
            "read" => "host:file-import.read",
            "image" or "preview" or "pdfPage" or "video" or "external" => "host:file-import.openPreview",
            "thumbnail" => "host:file-import.thumbnail",
            "release" => "host:file-import.release",
            _ => throw new InvalidDataException("Unknown ACTR file reference operation."),
        });
        if (operation == "release")
        {
            FileReferences.Release(fileId);
            ui.Post(_ => { if (video?.Identity.FileId == fileId) CloseVideo(); }, null);
            return null;
        }

        if (operation == "video")
            return await OnUiAsync(() => PlaceVideo(fileId, input), cancellation);
        if (operation is "preview" or "external")
            return await OnUiAsync(() => PreviewDocumentAsync(fileId, operation == "external", input, cancellation), cancellation);

        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        deadline.CancelAfter(TimeSpan.FromSeconds(30));
        var file = FileReferences.Acquire(fileId);
        try
        {
            if (operation == "pdfPage")
            {
                if (!input.TryGetProperty("offset", out var offset) || !offset.TryGetInt32(out int index))
                    throw new InvalidDataException("Missing PDF page index.");
                await OnUiAsync(() =>
                {
                    RequirePreview(fileId);
                    return Task.FromResult<object?>(null);
                }, deadline.Token);
                var page = await ActrPdfPage.RenderAsync(file, index, deadline.Token).ConfigureAwait(false);
                file.RequireCurrent();
                return new ActrRendererReply(page, file);
            }
            var read = operation == "read"
                ? ReadSelectedFileAsync(input, file, deadline.Token)
                : ActrSelectedFileImage.RenderAsync(file, operation == "thumbnail", deadline.Token);
            var bytes = await read.ConfigureAwait(false);
            deadline.Token.ThrowIfCancellationRequested();
            file.RequireCurrent();
            // Count the operation while the reply waits for the renderer pipe.
            var base64 = bytes is null ? null : Convert.ToBase64String(bytes);
            if (operation == "read" && file.IsOriginal)
                return new ActrRendererReply(new { base64, version = file.Version }, file);
            return new ActrRendererReply(base64, file);
        }
        catch
        {
            file.Dispose();
            throw;
        }
    }

    private static async Task<byte[]?> ReadSelectedFileAsync(JsonElement input, ActrFileReferences.Lease file, CancellationToken cancellation)
    {
        if (!input.TryGetProperty("offset", out var value) || value.ValueKind != JsonValueKind.Number
            || !value.TryGetInt64(out var offset))
            throw new InvalidDataException("Invalid selected ACTR file read offset.");
        return await file.ReadAsync(offset, ActrFileReferences.ReadChunkBytes, cancellation).ConfigureAwait(false);
    }

    private string? ShowMenu(JsonElement input, CancellationToken cancellation)
    {
        if (menu is not null) throw new InvalidOperationException("An ACTR menu is already open.");
        var items = input.GetProperty("items");
        if (items.ValueKind != JsonValueKind.Array || items.GetArrayLength() is < 1 or > 128)
            throw new InvalidDataException("Invalid ACTR menu items.");
        var selected = input.TryGetProperty("selectedValue", out var selection) ? selection.GetString() : null;
        using var popup = CreatePopupMenu();
        if (popup.IsInvalid) throw new Win32Exception(Marshal.GetLastPInvokeError(), "Could not create the ACTR menu.");
        var values = new List<string>(items.GetArrayLength());
        foreach (var item in items.EnumerateArray())
        {
            var value = ReadString(item, "value", 1024, allowEmpty: true);
            var label = ReadString(item, "label", 1024, allowEmpty: true).Replace("&", "&&");
            var flags = (ReadOptionalBool(item, "disabled") ? MenuGrayed : 0) | (value == selected ? MenuChecked : 0);
            values.Add(value);
            if (!AppendMenuW(popup, flags, (nuint)values.Count, label))
                throw new Win32Exception(Marshal.GetLastPInvokeError(), "Could not add an ACTR menu item.");
        }
        var anchor = input.GetProperty("anchor");
        var scale = surface.DeviceDpi / 96.0;
        var x = ReadCoordinate(anchor, "x", surface.Width / scale);
        var y = ReadCoordinate(anchor, "y", surface.Height / scale);
        var height = ReadCoordinate(anchor, "height", surface.Height / scale);
        var point = surface.PointToScreen(new Point((int)(x * scale), Math.Min(surface.Height, (int)((y + height) * scale))));
        var ownerWindow = owner.Handle;
        if (GetForegroundWindow() != ownerWindow) return null;
        menu = popup;
        try
        {
            using var registration = cancellation.Register(() => ui.Post(_ =>
            {
                if (ReferenceEquals(menu, popup)) Deactivate();
            }, null));
            cancellation.ThrowIfCancellationRequested();
            // Native menu tracking also sees clicks dispatched to the separate Guest process.
            var command = TrackPopupMenuEx(popup, MenuReturnCommand | MenuNoNotify, point.X, point.Y, ownerWindow, IntPtr.Zero);
            var error = Marshal.GetLastPInvokeError();
            cancellation.ThrowIfCancellationRequested();
            if (command == 0 && error != 0) throw new Win32Exception(error, "Could not track the ACTR menu.");
            return command == 0 ? null : values[(int)command - 1];
        }
        finally { menu = null; }
    }

    private static double ReadCoordinate(JsonElement input, string name, double upperBound)
    {
        var value = input.GetProperty(name).GetDouble();
        if (!double.IsFinite(value)) throw new InvalidDataException("Invalid ACTR menu anchor.");
        return Math.Clamp(value, 0, Math.Max(upperBound, 0));
    }

    private async Task<object?> OnUiAsync(Func<Task<object?>> operation, CancellationToken cancellation)
    {
        var completion = new TaskCompletionSource<object?>(TaskCreationOptions.RunContinuationsAsynchronously);
        ui.Post(async _ =>
        {
            try
            {
                cancellation.ThrowIfCancellationRequested();
                completion.TrySetResult(await operation());
            }
            catch (Exception error) { completion.TrySetException(error); }
        }, null);
        return await completion.Task.WaitAsync(cancellation).ConfigureAwait(false);
    }

    public void Deactivate()
    {
        video?.Pause();
        if (menu is not null) EndMenu();
    }

    public void Dispose()
    {
        if (disposed) return;
        disposed = true;
        try
        {
            Deactivate();
            CloseVideo();
        }
        finally { files.Dispose(); }
    }

    internal static string ReadString(JsonElement input, string name, int limit, bool allowEmpty = false)
    {
        if (!input.TryGetProperty(name, out var field) || field.ValueKind != JsonValueKind.String
            || field.GetString() is not { } text || text.Length > limit || (!allowEmpty && text.Length == 0))
            throw new InvalidDataException($"Invalid Windows Host argument: {name}.");
        return text;
    }

    internal static bool ReadOptionalBool(JsonElement input, string name) =>
        input.TryGetProperty(name, out var field) && field.GetBoolean();

    private const uint MenuGrayed = 1;
    private const uint MenuChecked = 8;
    private const uint MenuNoNotify = 0x80;
    private const uint MenuReturnCommand = 0x100;

    private sealed class GuestMenuHandle() : SafeHandleZeroOrMinusOneIsInvalid(ownsHandle: true)
    {
        protected override bool ReleaseHandle() => DestroyMenu(handle);
    }

    [DllImport("user32", SetLastError = true)]
    private static extern GuestMenuHandle CreatePopupMenu();

    [DllImport("user32", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern bool AppendMenuW(GuestMenuHandle menu, uint flags, nuint id, string label);

    [DllImport("user32", SetLastError = true)]
    private static extern uint TrackPopupMenuEx(GuestMenuHandle menu, uint flags, int x, int y, IntPtr window, IntPtr parameters);

    [DllImport("user32")]
    private static extern bool DestroyMenu(IntPtr menu);

    [DllImport("user32")]
    private static extern bool EndMenu();

    [DllImport("user32")]
    private static extern IntPtr GetForegroundWindow();
}
