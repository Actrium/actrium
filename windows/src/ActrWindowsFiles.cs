using System.Text.Json;
using System.Text.RegularExpressions;
using static Actrium.Windows.ActrWindowsHost;

namespace Actrium.Windows;

internal sealed class ActrWindowsFiles(Form owner, string profile) : IDisposable
{
    private const int MaximumBytes = 7 * 1024 * 1024;
    private const int MaximumCachedBytes = 4 * MaximumBytes;
    private static readonly string[] ImageExtensions = [".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp"];
    private readonly string directory = Path.Combine(profile, "actr", "attachments", Guid.NewGuid().ToString("N"));
    private readonly Dictionary<string, (string Path, int Size, bool CanPreview)> cached = new();
    private bool picking;

    public ActrFileReferences References { get; } = new();

    public async Task<object> PickAsync(JsonElement input, Action requireAccess, CancellationToken cancellation)
    {
        if (picking) throw new InvalidOperationException("An ACTR file picker is already open.");
        picking = true;
        try { return await SelectAsync(input, requireAccess, cancellation); }
        finally { picking = false; }
    }

    private async Task<object> SelectAsync(JsonElement input, Action requireAccess, CancellationToken cancellation)
    {
        var source = ReadString(input, "source", 6);
        if (source is not ("photos" or "files")) throw new InvalidDataException("Invalid file picker source.");
        var cache = ReadOptionalBool(input, "cache");
        var reference = ReadOptionalBool(input, "reference");
        if (cache && reference) throw new InvalidDataException("Select one ACTR file representation.");
        using var dialog = new OpenFileDialog
        {
            Multiselect = ReadOptionalBool(input, "multiple"),
            Filter = FileFilter(source, input.GetProperty("accept")),
            CheckFileExists = true,
            RestoreDirectory = true,
        };
        if (dialog.ShowDialog(owner) != DialogResult.OK) return new { files = Array.Empty<object>() };
        cancellation.ThrowIfCancellationRequested();
        requireAccess();
        var paths = dialog.FileNames;
        if (paths.Length > 32) throw new IOException("Select at most 32 ACTR attachments.");
        if (!reference) return new { files = SelectLegacy(paths, cache) };

        var selected = await Task.Run(() => References.Select(paths, photos: source == "photos"), cancellation);
        try
        {
            cancellation.ThrowIfCancellationRequested();
            requireAccess();
            return new { files = selected };
        }
        catch
        {
            foreach (var file in selected) References.Release(file.FileId);
            throw;
        }
    }

    private List<object> SelectLegacy(string[] paths, bool cache)
    {
        var attachments = new List<object>();
        var added = new List<string>();
        var remaining = MaximumBytes;
        try
        {
            foreach (var path in paths)
            {
                var bytes = ReadFile(path, remaining);
                remaining -= bytes.Length;
                var name = Path.GetFileName(path);
                if (!cache) attachments.Add(new { name, base64 = Convert.ToBase64String(bytes) });
                else attachments.Add(Cache(name, bytes, added));
            }
        }
        catch
        {
            foreach (var id in added) Release(id);
            throw;
        }
        return attachments;
    }

    private object Cache(string name, byte[] bytes, List<string> added)
    {
        if (cached.Count >= 64 || cached.Values.Sum(x => x.Size) + bytes.Length > MaximumCachedBytes)
            throw new IOException("This ACTR tab's attachment cache is full.");
        var fileId = Guid.NewGuid().ToString("D");
        var extension = Path.GetExtension(name);
        var canPreview = ImageExtensions.Contains(extension, StringComparer.OrdinalIgnoreCase);
        Directory.CreateDirectory(directory);
        var path = Path.Combine(directory, fileId + (canPreview ? extension : ""));
        cached.Add(fileId, (path, bytes.Length, canPreview));
        added.Add(fileId);
        File.WriteAllBytes(path, bytes);
        return new { fileId, name, size = bytes.Length, canPreview };
    }

    public object? Cached(string action, string id)
    {
        if (action == "release") { Release(id); return null; }
        if (!cached.TryGetValue(id, out var file))
            throw new FileNotFoundException("This ACTR tab does not own the attachment.");
        if (action != "preview" || !file.CanPreview)
            throw new InvalidDataException("This ACTR attachment cannot be previewed.");
        return new Uri(file.Path).AbsoluteUri;
    }

    private void Release(string id)
    {
        if (!cached.TryGetValue(id, out var file)) return;
        File.Delete(file.Path);
        cached.Remove(id);
    }

    private const long MaxStagedBytes = 256L * 1024 * 1024;
    private FileStream? spool;
    private long transfer;
    private bool exporting;

    public object AbortExport(JsonElement input)
    {
        var id = input.GetProperty("transfer").GetInt64();
        if (!exporting && id == transfer)
        {
            spool?.Dispose();
            spool = null;
        }
        return new { saved = false };
    }

    public async Task<object> SaveAsync(JsonElement input, Action requireAccess, CancellationToken cancellation)
    {
        if (exporting) throw new InvalidOperationException("An export is already in progress.");
        exporting = true;
        try
        {
            var action = ReadString(input, "action", 9);
            if (action == "reference")
            {
                var id = ActrFileReferences.ReadId(input);
                using var file = References.Acquire(id);
                using var source = file.OpenReadStream(cancellation);
                return await PresentAsync(file.Name, source, () =>
                {
                    requireAccess();
                    file.RequireCurrent();
                    file.CheckUnchanged();
                }, cancellation);
            }
            return await SaveGeneratedAsync(input, action, requireAccess, cancellation);
        }
        finally { exporting = false; }
    }

    private async Task<object> SaveGeneratedAsync(
        JsonElement input, string action, Action requireAccess, CancellationToken cancellation)
    {
        var id = input.GetProperty("transfer").GetInt64();
        if (id <= 0) throw new InvalidDataException("Invalid export transfer.");
        if (spool != null && transfer != id)
        {
            if (action is not ("write" or "finish") || input.GetProperty("offset").GetInt64() != 0)
                throw new InvalidDataException("Invalid export transfer.");
            spool.Dispose();
            spool = null;
        }
        var retain = false;
        try
        {
            var offset = input.GetProperty("offset").GetInt64();
            if (offset != (spool?.Length ?? 0)) throw new InvalidDataException("Invalid export offset.");
            transfer = id;
            spool ??= new FileStream(Path.Combine(Path.GetTempPath(), Path.GetRandomFileName()),
                FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None, 65536, FileOptions.DeleteOnClose | FileOptions.Asynchronous);
            if (action == "write")
            {
                const int encodedLimit = 4 * ((ActrFileReferences.ReadChunkBytes + 2) / 3);
                var data = Convert.FromBase64String(ReadString(input, "base64", encodedLimit));
                if (data.Length is 0 or > ActrFileReferences.ReadChunkBytes)
                    throw new InvalidDataException("Invalid export chunk.");
                if (offset > MaxStagedBytes - data.Length)
                    throw new InvalidDataException("Generated file exceeds 256 MiB.");
                await spool.WriteAsync(data, cancellation);
                retain = true;
                return new { saved = false };
            }
            if (action != "finish") throw new InvalidDataException("Unknown export action.");
            spool.Position = 0;
            return await PresentAsync(ReadString(input, "name", 255), spool, requireAccess, cancellation);
        }
        finally
        {
            if (!retain) { spool?.Dispose(); spool = null; }
        }
    }

    private async Task<object> PresentAsync(
        string name, Stream source, Action validate, CancellationToken cancellation)
    {
        if (name is "." or ".." || name.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
            throw new InvalidDataException("The ACTR export requires a file name.");
        validate();
        using var dialog = new SaveFileDialog { FileName = name, AddExtension = false, RestoreDirectory = true };
        if (dialog.ShowDialog(owner) != DialogResult.OK) return new { saved = false };
        validate();
        var temporary = Path.Combine(Path.GetDirectoryName(dialog.FileName)!, "." + Guid.NewGuid().ToString("N") + ".tmp");
        var output = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None, 65536, true);
        try
        {
            using (output)
                await Task.Run(() => source.CopyToAsync(output, 65536, cancellation), cancellation);
            cancellation.ThrowIfCancellationRequested();
            if (source.Position != source.Length) throw new EndOfStreamException("Incomplete export.");
            validate();
            File.Move(temporary, dialog.FileName, overwrite: true);
            return new { saved = true };
        }
        finally { File.Delete(temporary); }
    }

    private static string FileFilter(string source, JsonElement accepts)
    {
        if (accepts.ValueKind != JsonValueKind.Array || accepts.GetArrayLength() > 64)
            throw new InvalidDataException("Invalid ACTR file filters.");
        var extensions = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        if (source == "photos") extensions.UnionWith(ImageExtensions);
        foreach (var item in accepts.EnumerateArray())
        {
            var value = item.GetString() ?? throw new InvalidDataException("Invalid ACTR file filter.");
            if (value == "image/*") extensions.UnionWith(ImageExtensions);
            else if (value == "image/jpeg") extensions.UnionWith([".jpg", ".jpeg"]);
            else if (value == "text/plain") extensions.Add(".txt");
            else if (value == "application/pdf") extensions.Add(".pdf");
            else if (Regex.IsMatch(value, @"\A\.[A-Za-z0-9]{1,12}\z", RegexOptions.CultureInvariant)) extensions.Add(value);
        }
        return extensions.Count == 0 ? "All files|*.*" : "Supported files|" + string.Join(';', extensions.Select(ext => "*" + ext));
    }

    private static byte[] ReadFile(string path, int remaining)
    {
        using var input = File.OpenRead(path);
        var length = input.Length;
        if (length > remaining) throw new IOException("Selected ACTR attachments exceed 7 MiB.");
        var data = new byte[(int)length];
        input.ReadExactly(data);
        return data;
    }

    public void Dispose()
    {
        spool?.Dispose();
        References.Dispose();
        if (Directory.Exists(directory)) Directory.Delete(directory, recursive: true);
        cached.Clear();
    }
}
