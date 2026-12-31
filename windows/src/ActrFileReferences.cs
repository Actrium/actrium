using Microsoft.Win32.SafeHandles;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace Actrium.Windows;

internal readonly record struct ActrVideoSession(Guid FileId, int Session)
{
    internal bool Matches(Guid id, int session) => FileId == id && Session == session;
}

internal sealed class ActrFileReferences : IDisposable
{
    internal const int ReadChunkBytes = 256 * 1024;
    private const long MaximumFileSize = 9_007_199_254_740_991;
    private const int MaximumFiles = 64;
    private const int MaximumOperations = 12;
    private static readonly SemaphoreSlim GlobalOperations = new(24, 24);
    private readonly Dictionary<Guid, SelectedFile> files = new();
    private readonly object gate = new();
    private int operations;
    private bool disposed;

    internal sealed record Metadata(Guid FileId, string Name, long Size, string Type)
    {
        internal required Guid Version { get; init; }
    }

    internal enum Source { Picker, Photos, Stored }

    public static Guid ReadId(JsonElement input)
    {
        if (!input.TryGetProperty("fileId", out var value) || value.ValueKind != JsonValueKind.String
            || value.GetString() is not { Length: 36 } text || !Guid.TryParseExact(text, "D", out var id))
            throw new InvalidDataException("Invalid selected ACTR file ID.");
        return id;
    }

    internal bool IsStored(Guid id)
    {
        lock (gate) return files.TryGetValue(id, out var item) && item.Kind == Source.Stored;
    }

    internal Guid RegisterStored(string path)
    {
        return Register([path], Source.Stored)[0].FileId;
    }

    public Metadata[] Select(string[] paths, bool photos = false) =>
        Register(paths, photos ? Source.Photos : Source.Picker);

    private Metadata[] Register(string[] paths, Source kind)
    {
        var selected = new List<SelectedFile>(paths.Length);
        try
        {
            foreach (var path in paths)
                selected.Add(Open(path, kind));
            lock (gate)
            {
                ObjectDisposedException.ThrowIf(disposed, this);
                if (selected.Count > MaximumFiles - files.Count)
                    throw new IOException("Release some selected ACTR files before selecting more.");
                foreach (var file in selected)
                    files.Add(file.Info.FileId, file);
            }
        }
        catch
        {
            foreach (var file in selected)
                file.Handle.Dispose();
            throw;
        }
        return selected.Select(file => file.Info).ToArray();
    }

    private sealed record Grant(string Path, ulong Volume, Guid File, long Created);

    [StructLayout(LayoutKind.Sequential)]
    private struct FileIdInfo
    {
        public ulong Volume;
        public Guid File;
    }

    [DllImport("kernel32.dll", EntryPoint = "GetFileInformationByHandleEx", ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetFileId(SafeFileHandle handle, int informationClass, out FileIdInfo info, uint size);

    private static Grant Identify(SelectedFile file)
    {
        const int fileIdInfo = 18;
        if (file.Kind != Source.Picker || !GetFileId(file.Handle, fileIdInfo, out var info,
                (uint)Marshal.SizeOf<FileIdInfo>()) || info.File == Guid.Empty)
            throw new IOException("Cannot identify the selected original.");
        return new Grant(file.OriginalPath, info.Volume, info.File, File.GetCreationTimeUtc(file.Handle).Ticks);
    }

    internal string OriginalGrant(Guid id)
    {
        lock (gate)
        {
            if (!files.TryGetValue(id, out var file)) throw new IOException("The original is unavailable.");
            return JsonSerializer.Serialize(Identify(file));
        }
    }

    internal Metadata Restore(Guid id, string value)
    {
        var grant = JsonSerializer.Deserialize<Grant>(value) ?? throw new IOException("Invalid original grant.");
        var selected = Open(grant.Path, Source.Picker, id);
        try
        {
            if (Identify(selected) != grant) throw new IOException("The original was replaced. Select it again.");
            lock (gate)
            {
                ObjectDisposedException.ThrowIf(disposed, this);
                if (files.TryGetValue(id, out var live))
                {
                    if (Identify(live) != grant) throw new IOException("The original changed.");
                    return live.Info;
                }
                if (files.Count >= MaximumFiles) throw new IOException("Too many selected files.");
                files.Add(id, selected);
                var info = selected.Info;
                selected = null;
                return info;
            }
        }
        finally { selected?.Handle.Dispose(); }
    }

    public Lease Acquire(Guid id)
    {
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(disposed, this);
            if (!files.TryGetValue(id, out var file))
                throw new FileNotFoundException("This ACTR document does not own the selected file.");
            if (operations == MaximumOperations || !GlobalOperations.Wait(0))
                throw new IOException("Too many selected ACTR file operations are in progress.");
            operations++;
            file.Uses++;
            return new Lease(this, file);
        }
    }

    private void RequireCurrent(SelectedFile selected)
    {
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(disposed, this);
            if (files.GetValueOrDefault(selected.Info.FileId) != selected)
                throw new IOException("The selected file changed or was released.");
        }
    }

    public void Release(Guid id)
    {
        lock (gate)
        {
            if (files.Remove(id, out var file))
                Remove(file);
        }
    }

    public void Dispose()
    {
        lock (gate)
        {
            disposed = true;
            foreach (var file in files.Values)
                Remove(file);
            files.Clear();
        }
    }

    private static SelectedFile Open(string path, Source kind, Guid? id = null)
    {
        SafeFileHandle? handle = null;
        var opened = false;
        try
        {
            // Keep the selected bytes stable even if the path is renamed or replaced.
            const FileShare share = FileShare.Read | FileShare.Delete;
            const FileOptions options = FileOptions.Asynchronous | FileOptions.RandomAccess;
            if (OperatingSystem.IsWindows())
            {
                handle = CreateFile(WindowsFilePath(path), GenericRead, share, 0, FileMode.Open,
                    (uint)options | OpenReparsePoint | AnonymousSecurityQos, 0);
                RequireRegularWindowsFile(handle);
            }
            else
            {
                handle = File.OpenHandle(path, FileMode.Open, FileAccess.Read, share, options);
            }
            var size = RandomAccess.GetLength(handle);
            if (size is < 0 or > MaximumFileSize)
                throw new IOException("The selected ACTR file size is unavailable.");
            // A picker ID is also the initial read version. Only the ID survives a save.
            var version = Guid.NewGuid();
            var info = new Metadata(id ?? version, Path.GetFileName(path), size, MediaType(path)) { Version = version };
            var selected = new SelectedFile(handle, info, File.GetLastWriteTimeUtc(handle), Path.GetFullPath(path), kind);
            opened = true;
            return selected;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            throw new IOException("The selected ACTR file is unavailable.", error);
        }
        finally
        {
            if (!opened) handle?.Dispose();
        }
    }

    private static string WindowsFilePath(string path)
    {
        var fullPath = Path.GetFullPath(path);
        if (fullPath.StartsWith(@"\\?\", StringComparison.Ordinal)
            || fullPath.StartsWith(@"\\.\", StringComparison.Ordinal))
            return fullPath;
        return fullPath.StartsWith(@"\\", StringComparison.Ordinal)
            ? @"\\?\UNC\" + fullPath[2..]
            : @"\\?\" + fullPath;
    }

    private static void RequireRegularWindowsFile(SafeFileHandle handle)
    {
        if (handle.IsInvalid || !GetFileInformationByHandleEx(handle, FileAttributeTagInfoClass,
                out var info, (uint)Marshal.SizeOf<FileAttributeTagInfo>()))
            throw new IOException("Could not open or inspect the selected file.",
                new Win32Exception(Marshal.GetLastPInvokeError()));
        if ((info.Attributes & (FileAttributes.ReparsePoint | FileAttributes.Directory | FileAttributes.Device)) != 0)
            throw new IOException("The selected ACTR path must be a regular file.");
    }

    internal static bool AllowsExternalPreview(string path) =>
        IsOfficeDocument(path) || IsVideoDocument(path) || Path.GetExtension(path).ToLowerInvariant() is
            ".pdf" or ".txt" or ".md" or ".markdown" or ".json" or ".csv" or ".tsv" or ".rtf" or
            ".odt" or ".ods" or ".odp" or ".pages" or ".numbers" or ".key" or ".epub" or
            ".mp3" or ".m4a" or ".aac" or ".wav" or ".flac" or ".ogg" or ".opus" or ".aif" or
            ".aiff" or ".zip" or ".7z" or ".rar" or ".tar" or ".gz" or ".tgz" or ".bz2" or
            ".xz";

    internal static bool IsVideoDocument(string path) =>
        Path.GetExtension(path).ToLowerInvariant() is ".mp4" or ".mov" or ".m4v" or ".webm" or ".mkv" or ".avi" or ".mpeg" or ".mpg" or ".3gp";

    internal static bool IsPdfDocument(string path) =>
        string.Equals(Path.GetExtension(path), ".pdf", StringComparison.OrdinalIgnoreCase);

    internal static bool IsTextDocument(string path) =>
        Path.GetExtension(path).ToLowerInvariant() is ".txt" or ".md" or ".markdown" or ".json";

    internal static bool IsOfficeDocument(string path) =>
        Path.GetExtension(path).ToLowerInvariant() is ".doc" or ".docx" or ".xls" or ".xlsx" or ".ppt" or ".pptx";

    [DllImport("kernel32.dll", ExactSpelling = true, SetLastError = true)]
    private static extern SafeFileHandle ReOpenFile(SafeFileHandle original, uint access, FileShare share, uint flags);

    [DllImport("kernel32.dll", EntryPoint = "GetFinalPathNameByHandleW", ExactSpelling = true,
        CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint FinalPath(SafeFileHandle handle, System.Text.StringBuilder path, uint length, uint flags);

    private const uint GenericRead = 0x80000000;
    private const uint OpenReparsePoint = 0x00200000;
    private const uint AnonymousSecurityQos = 0x00100000;
    private const int FileAttributeTagInfoClass = 9;

    [StructLayout(LayoutKind.Sequential)]
    private struct FileAttributeTagInfo
    {
        public FileAttributes Attributes;
        public uint ReparseTag;
    }

    [DllImport("kernel32.dll", EntryPoint = "CreateFileW", CharSet = CharSet.Unicode,
        ExactSpelling = true, SetLastError = true)]
    private static extern SafeFileHandle CreateFile(string path, uint access, FileShare share,
        nint securityAttributes, FileMode mode, uint flags, nint template);

    [DllImport("kernel32.dll", ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetFileInformationByHandleEx(SafeFileHandle handle, int informationClass,
        out FileAttributeTagInfo information, uint size);

    private static void Remove(SelectedFile file)
    {
        file.Removed = true;
        if (file.Uses == 0)
            file.Handle.Dispose();
    }

    private void ReleaseOperation(SelectedFile file)
    {
        lock (gate)
        {
            if (--file.Uses == 0 && file.Removed)
                file.Handle.Dispose();
            operations--;
            GlobalOperations.Release();
        }
    }

    private static string MediaType(string path) => Path.GetExtension(path).ToLowerInvariant() switch
    {
        ".png" => "image/png", ".jpg" or ".jpeg" => "image/jpeg", ".gif" => "image/gif",
        ".bmp" => "image/bmp", ".webp" => "image/webp", ".tif" or ".tiff" => "image/tiff",
        ".heic" => "image/heic", ".heif" => "image/heif", ".avif" => "image/avif",
        ".ico" => "image/vnd.microsoft.icon", ".svg" => "image/svg+xml",
        ".pdf" => "application/pdf", ".txt" => "text/plain", ".md" => "text/markdown",
        ".csv" => "text/csv", ".json" => "application/json", ".html" or ".htm" => "text/html",
        ".doc" => "application/msword", ".xls" => "application/vnd.ms-excel",
        ".ppt" => "application/vnd.ms-powerpoint",
        ".docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ".xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ".pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ".zip" => "application/zip",
        _ => "",
    };

    internal sealed class SelectedFile(SafeFileHandle handle, Metadata info, DateTime lastWrite, string path, Source kind)
    {
        internal SafeFileHandle Handle { get; } = handle;
        internal Metadata Info { get; } = info;
        internal string OriginalPath { get; } = path;
        internal int Uses { get; set; }
        internal bool Removed { get; set; }
        internal Source Kind { get; } = kind;

        internal void CheckUnchanged()
        {
            if (RandomAccess.GetLength(Handle) != Info.Size || File.GetLastWriteTimeUtc(Handle) != lastWrite)
                throw new IOException("The selected ACTR file changed. Select it again.");
        }
    }

    internal sealed class Lease(ActrFileReferences owner, SelectedFile selected) : IDisposable
    {
        private SelectedFile? file = selected;
        public long Size => Current.Info.Size;
        internal Guid Version => Current.Info.Version;
        internal bool IsOriginal => Current.Kind == Source.Picker;
        private const int PageBytes = 1024 * 1024;
        internal int PageCount => (int)Math.Max(1, (Size + PageBytes - 1) / PageBytes);
        public string Name => Current.Info.Name;

        private SelectedFile Current => file ?? throw new ObjectDisposedException(nameof(Lease));

        public Stream OpenReadStream(CancellationToken cancellation) => new SelectedFileStream(Current, cancellation);

        public void CheckUnchanged() => Current.CheckUnchanged();

        internal void RequireCurrent() => owner.RequireCurrent(Current);

        internal SafeFileHandle LockEditPath(out string path)
        {
            if (!IsOriginal) throw new InvalidOperationException("Only picked files can be edited.");
            RequireCurrent();
            return LockPreviewPath(out path);
        }

        internal Metadata Commit(string staged, CancellationToken cancellation = default)
        {
            lock (owner.gate)
            {
                // Release the no-delete guard immediately before the same-volume replacement.
                LockEditPath(out var path).Dispose();
                cancellation.ThrowIfCancellationRequested();
                File.Replace(staged, path, null);
                var id = Current.Info.FileId;
                owner.Release(id);
                try
                {
                    var updated = Open(path, Source.Picker, id);
                    owner.files.Add(id, updated);
                    return updated.Info;
                }
                catch (IOException error)
                {
                    throw new InvalidOperationException("The original was saved but could not be reopened. Select it again.", error);
                }
            }
        }

        // Pin the original file against rename/delete until the shell accepts the request.
        internal SafeFileHandle LockPreviewPath(out string path)
        {
            CheckUnchanged();
            path = Current.OriginalPath;
            var guard = ReOpenFile(Current.Handle, GenericRead, FileShare.Read, 0);
            try
            {
                if (guard.IsInvalid)
                    throw new IOException("The document is unavailable.", new Win32Exception(Marshal.GetLastPInvokeError()));
                var buffer = new System.Text.StringBuilder(32768);
                var count = FinalPath(guard, buffer, (uint)buffer.Capacity, 0);
                if (count == 0 || count >= buffer.Capacity ||
                    !string.Equals(buffer.ToString(), WindowsFilePath(path), StringComparison.OrdinalIgnoreCase))
                    throw new IOException("The selected file moved. Select it again.");
                return guard;
            }
            catch
            {
                guard.Dispose();
                throw;
            }
        }

        internal async Task<string?> ReadTextPreviewAsync(int index, CancellationToken cancellation)
        {
            cancellation.ThrowIfCancellationRequested();
            CheckUnchanged();
            if (Size > 16 * PageBytes) return null;
            if (index < 0 || index >= PageCount) throw new InvalidDataException("Invalid text preview page.");
            var start = index * PageBytes;
            var end = (int)Math.Min(start + PageBytes, Size);
            var offset = Math.Max(0, start - 3);
            var bytes = await ReadRangeAsync(offset, end - offset + 1, cancellation).ConfigureAwait(false);
            // Both pages move their boundary back to the same UTF-8 leading byte.
            int Boundary(int position)
            {
                var i = position - offset;
                if (position != Size)
                    while (i > Math.Max(0, position - offset - 3) && (bytes[i] & 0xc0) == 0x80) i--;
                return i;
            }
            var first = Boundary(start);
            return System.Text.Encoding.UTF8.GetString(bytes, first, Boundary(end) - first);
        }

        public Task<byte[]> ReadAsync(long offset, int count, CancellationToken cancellation)
        {
            if (count is < 0 or > ReadChunkBytes) throw new InvalidDataException("Invalid selected ACTR file read range.");
            return ReadRangeAsync(offset, count, cancellation);
        }

        private async Task<byte[]> ReadRangeAsync(long offset, int count, CancellationToken cancellation)
        {
            var source = Current;
            if (offset < 0 || offset > source.Info.Size)
                throw new InvalidDataException("Invalid selected ACTR file read range.");
            cancellation.ThrowIfCancellationRequested();
            source.CheckUnchanged();
            var data = new byte[(int)Math.Min(count, source.Info.Size - offset)];
            for (var read = 0; read < data.Length;)
            {
                var received = await RandomAccess.ReadAsync(source.Handle, data.AsMemory(read), offset + read, cancellation)
                    .ConfigureAwait(false);
                if (received == 0)
                    throw new IOException("The selected ACTR file changed. Select it again.");
                read += received;
            }
            source.CheckUnchanged();
            return data;
        }

        public void Dispose()
        {
            if (Interlocked.Exchange(ref file, null) is { } source)
                owner.ReleaseOperation(source);
        }
    }

    private sealed class SelectedFileStream(SelectedFile file, CancellationToken cancellation) : Stream
    {
        private long position;

        public override bool CanRead => true;
        public override bool CanSeek => true;
        public override bool CanWrite => false;
        public override long Length => file.Info.Size;
        public override long Position
        {
            get => position;
            set
            {
                ArgumentOutOfRangeException.ThrowIfNegative(value);
                position = value;
            }
        }

        public override int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

        public override int Read(Span<byte> buffer)
        {
            cancellation.ThrowIfCancellationRequested();
            if (Position >= Length)
                return 0;
            var count = RandomAccess.Read(file.Handle, buffer[..(int)Math.Min(buffer.Length, Length - Position)], Position);
            Position += count;
            return count;
        }

        public override long Seek(long offset, SeekOrigin origin)
        {
            Position = checked(offset + (origin switch
            {
                SeekOrigin.Begin => 0,
                SeekOrigin.Current => Position,
                SeekOrigin.End => Length,
                _ => throw new ArgumentOutOfRangeException(nameof(origin)),
            }));
            return Position;
        }

        public override void Flush() { }
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }
}
