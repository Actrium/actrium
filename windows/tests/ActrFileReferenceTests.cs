using Actrium.Windows;

internal static class ActrFileReferenceTests
{
    private static void VerifyRestoration(string root)
    {
        var path = Path.Combine(root, "restore.txt");
        File.WriteAllText(path, "original");
        using var first = new ActrFileReferences();
        var id = first.Select([path]).Single().FileId;
        var grant = first.OriginalGrant(id);
        first.Dispose();
        using var next = new ActrFileReferences();
        var restored = next.Restore(id, grant);
        Check(restored.FileId == id && restored.Version != id && restored.Size == 8);
        next.Release(id);
        File.Move(path, path + ".old");
        File.WriteAllText(path, "replaced");
        Reject<IOException>(() => next.Restore(id, grant));
        Reject<FileNotFoundException>(() => next.Acquire(id));
    }

    internal static async Task RunAsync()
    {
        var id = Guid.NewGuid();
        var replacement = new ActrVideoSession(id, 2);
        Check(!replacement.Matches(id, 1));
        Check(!replacement.Matches(Guid.NewGuid(), 2));
        Check(replacement.Matches(id, 2));

        var root = Directory.CreateTempSubdirectory("actrium-selected-files-");
        try
        {
            Check(ActrFileReferences.IsOfficeDocument("Budget.XLSX"));
            Check(ActrFileReferences.IsOfficeDocument("deck.ppt"));
            foreach (var ext in new[] { "MP4", "MOV", "m4v", "webm", "mkv", "avi", "mpeg", "mpg", "3gp" })
                Check(ActrFileReferences.IsVideoDocument("movie." + ext));
            Check(!ActrFileReferences.IsVideoDocument("movie.mp4.exe"));
            Check(!ActrFileReferences.IsVideoDocument("playlist.m3u8"));
            Check(ActrFileReferences.IsPdfDocument("book.PDF"));
            Check(!ActrFileReferences.IsPdfDocument("book.pdf.exe"));
            Check(ActrFileReferences.IsTextDocument("notes.MARKDOWN"));
            Check(!ActrFileReferences.IsTextDocument("notes.txt.exe"));
            Check(!ActrFileReferences.IsOfficeDocument("letter.docx.exe"));
            foreach (var name in new[] { "report.DOCX", "book.pdf", "notes.txt", "data.json", "clip.mp4" })
                Check(ActrFileReferences.AllowsExternalPreview(name));
            foreach (var name in new[] { "setup.msi", "run.exe", "doc.pdf.bat", "run.ps1", "link.lnk", "a.html", "unknown" })
                Check(!ActrFileReferences.AllowsExternalPreview(name));
            if (OperatingSystem.IsWindows()) VerifyRestoration(root.FullName);
            await VerifyTextPreviewAsync(root.FullName);
            var path = Path.Combine(root.FullName, "attachment.txt");
            const int size = 16 * 1024 * 1024;
            await using (var file = File.Create(path))
            {
                file.SetLength(size);
                file.Position = size - 1;
                file.WriteByte(42);
            }

            using var document = new ActrFileReferences();
            using var other = new ActrFileReferences();
            if (OperatingSystem.IsWindows())
                RejectFileSymlink(document, path, Path.Combine(root.FullName, "attachment-link.txt"));
            Reject<IOException>(() => document.Select([path, Path.Combine(root.FullName, "missing.txt")]));
            using (File.Open(path, FileMode.Open, FileAccess.Read, FileShare.None)) { }
            if (OperatingSystem.IsWindows())
            {
                using var writer = File.Open(path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete);
                Reject<IOException>(() => document.Select([path]));
            }
            var selected = document.Select([path]).Single();
            Check(selected is { Name: "attachment.txt", Size: size, Type: "text/plain" });
            Reject<FileNotFoundException>(() => other.Acquire(selected.FileId));

            using var upload = document.Acquire(selected.FileId);
            Check((await upload.ReadAsync(0, ActrFileReferences.ReadChunkBytes, default)).Length == 256 * 1024);
            if (OperatingSystem.IsWindows())
                Reject<IOException>(() => RewriteLastByte(path, size));
            await RejectAsync<InvalidDataException>(() => upload.ReadAsync(size + 1, 1, default));
            Check((await upload.ReadAsync(size - 1, 2, default)).SequenceEqual(new byte[] { 42 }));
            using var cancelled = new CancellationTokenSource();
            cancelled.Cancel();
            await RejectAsync<OperationCanceledException>(() => upload.ReadAsync(0, 1, cancelled.Token));

            if (OperatingSystem.IsWindows())
            {
                using var guard = upload.LockPreviewPath(out var verified);
                Check(string.Equals(verified, path, StringComparison.OrdinalIgnoreCase));
            }
            document.Release(selected.FileId);
            document.Release(selected.FileId);
            Reject<FileNotFoundException>(() => document.Acquire(selected.FileId));
            var renamed = Path.Combine(root.FullName, "renamed.txt");
            File.Move(path, renamed);
            await File.WriteAllTextAsync(path, "Replacement");
            if (OperatingSystem.IsWindows())
                Reject<IOException>(() => upload.LockPreviewPath(out _));
            Check((await upload.ReadAsync(size - 1, 1, default)).Single() == 42);
            if (OperatingSystem.IsWindows())
                Reject<IOException>(() => RewriteLastByte(renamed, size));
            upload.Dispose();
            RewriteLastByte(renamed, size);

            var reopened = document.Select([renamed]).Single();
            using (var reading = document.Acquire(reopened.FileId))
                Check((await reading.ReadAsync(size - 1, 1, default)).Single() == 99);
            document.Dispose();
            Reject<ObjectDisposedException>(() => document.Acquire(reopened.FileId));
        }
        finally
        {
            root.Delete(recursive: true);
        }
    }

    private static async Task VerifyTextPreviewAsync(string root)
    {
        var path = Path.Combine(root, "large.txt");
        const int page = 1024 * 1024;
        var text = new string('a', page - 2) + "\U0001F600" + new string('b', 15 * page - 2);
        await File.WriteAllTextAsync(path, text);
        using var files = new ActrFileReferences();
        using var selected = files.Acquire(files.RegisterStored(path));
        Check(selected.PageCount == 16);
        var first = await selected.ReadTextPreviewAsync(0, default);
        var second = await selected.ReadTextPreviewAsync(1, default);
        Check(first == text[..(page - 2)] && second == text[(page - 2)..(2 * page - 2)]);
        Check((await selected.ReadTextPreviewAsync(15, default))?.Length == page);
        await RejectAsync<InvalidDataException>(() => selected.ReadTextPreviewAsync(16, default));
        await RejectAsync<OperationCanceledException>(() => selected.ReadTextPreviewAsync(0, new CancellationToken(true)));
        var large = Path.Combine(root, "too-large.txt");
        using (var stream = File.Create(large)) stream.SetLength(16 * page + 1);
        using var oversized = files.Acquire(files.Select([large]).Single().FileId);
        Check(await oversized.ReadTextPreviewAsync(0, default) is null);
        if (OperatingSystem.IsWindows()) VerifyReferenceEdits(root);
    }

    private static void VerifyReferenceEdits(string root)
    {
        var path = Path.Combine(root, "original.txt");
        File.WriteAllText(path, "old");
        using var files = new ActrFileReferences();
        var id = files.Select([path]).Single().FileId;
        using var original = files.Acquire(id);
        Check(original.Version == id);
        var stage = Path.Combine(root, "stage");
        File.WriteAllText(stage, "new");
        var updated = original.Commit(stage);
        using var next = files.Acquire(id);
        Check(updated.FileId == id && next.Version != id && File.ReadAllText(path) == "new");
        Reject<IOException>(original.RequireCurrent);
        using var stored = files.Acquire(files.RegisterStored(path));
        using var photo = files.Acquire(files.Select([path], photos: true).Single().FileId);
        Reject<InvalidOperationException>(() => stored.LockEditPath(out _));
        Reject<InvalidOperationException>(() => photo.LockEditPath(out _));
        files.Release(id);
        File.WriteAllText(stage, "stale");
        Reject<IOException>(() => next.Commit(stage));
        Check(File.ReadAllText(path) == "new");
    }

    private static void RejectFileSymlink(ActrFileReferences document, string target, string link)
    {
        try
        {
            File.CreateSymbolicLink(link, target);
        }
        catch (IOException error) when ((error.HResult & 0xffff) == 1314)
        {
            // Windows may require Developer Mode or the create-symlink privilege.
            return;
        }
        Reject<IOException>(() => document.Select([link]));
    }

    private static void RewriteLastByte(string path, long size)
    {
        using var writer = File.Open(path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete);
        writer.Position = size - 1;
        writer.WriteByte(99);
        Check(writer.Length == size);
    }

    private static void Check(bool condition)
    {
        if (!condition) throw new InvalidOperationException("Unexpected selected-file result.");
    }

    private static void Reject<T>(Action action) where T : Exception
    {
        try { action(); }
        catch (T) { return; }
        throw new InvalidOperationException($"Expected {typeof(T).Name}.");
    }

    private static async Task RejectAsync<T>(Func<Task> action) where T : Exception
    {
        try { await action(); }
        catch (T) { return; }
        throw new InvalidOperationException($"Expected {typeof(T).Name}.");
    }
}
