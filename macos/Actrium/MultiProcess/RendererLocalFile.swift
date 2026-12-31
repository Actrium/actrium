import ActriumIPC
import Foundation
import ImageIO
import UniformTypeIdentifiers

nonisolated final class RendererLocalFile: Sendable {
    enum Failure: LocalizedError {
        case unavailable, changed, invalidOffset, tooManyOpenFiles, savedButUnavailable

        var errorDescription: String? {
            switch self {
            case .savedButUnavailable: "The original was saved but could not be reopened. Select it again."
            case .unavailable: "The selected file is unavailable."
            case .changed: "The selected file changed. Select it again."
            case .invalidOffset: "Invalid selected file read offset."
            case .tooManyOpenFiles: "Release some selected files before selecting more."
            }
        }
    }

    // The initial ID doubles as the first version. Reopening preserves only the ID.
    let version = UUID()
    let reference: GuestFileImportReply.Reference
    private let descriptor: Int32
    private let selectedURL: URL
    private let scopedURL: URL?
    private let modificationSeconds: Int
    private let modificationNanoseconds: Int

    enum Source: Sendable { case pickedFile, photo, storedCopy }
    let source: Source

    init(url: URL, type: UTType? = nil, source: Source = .pickedFile, id: UUID? = nil) throws {
        self.source = source
        let scoped = url.startAccessingSecurityScopedResource()
        var opened = false
        defer { if scoped && !opened { url.stopAccessingSecurityScopedResource() } }
        let fd = open(url.path, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        guard fd >= 0 else { throw Failure.unavailable }
        var info = stat()
        guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
              (0...9_007_199_254_740_991).contains(info.st_size) else {
            close(fd)
            throw Failure.unavailable
        }
        descriptor = fd
        selectedURL = url
        scopedURL = scoped ? url : nil
        modificationSeconds = info.st_mtimespec.tv_sec
        modificationNanoseconds = info.st_mtimespec.tv_nsec
        let mime = (type ?? UTType(filenameExtension: url.pathExtension))?.preferredMIMEType ?? ""
        reference = .init(fileId: id ?? version, name: url.lastPathComponent, size: Int(info.st_size), type: mime)
        opened = true
    }

    deinit {
        close(descriptor)
        scopedURL?.stopAccessingSecurityScopedResource()
    }

    private struct OriginalGrant: Codable {
        let bookmark: Data
        let scoped: Bool
        let identity: String
    }

    private func identity() throws -> String {
        var info = stat()
        guard fstat(descriptor, &info) == 0 else { throw Failure.unavailable }
        let values = try selectedURL.resourceValues(forKeys: [.volumeUUIDStringKey])
        guard let volume = values.volumeUUIDString else { throw Failure.unavailable }
        let birth = info.st_birthtimespec
        return "\(volume):\(info.st_ino):\(birth.tv_sec):\(birth.tv_nsec)"
    }

    func originalGrant() throws -> String {
        guard source == .pickedFile else { throw Failure.unavailable }
        let url = try documentURL()
        let scoped = scopedURL != nil
        let bookmark = try url.bookmarkData(options: scoped ? [.withSecurityScope] : [])
        let grant = OriginalGrant(bookmark: bookmark, scoped: scoped, identity: try identity())
        return String(decoding: try JSONEncoder().encode(grant), as: UTF8.self)
    }

    static func restore(_ value: String, id: UUID) throws -> RendererLocalFile {
        let grant = try JSONDecoder().decode(OriginalGrant.self, from: Data(value.utf8))
        var stale = false
        var options: URL.BookmarkResolutionOptions = [.withoutUI, .withoutMounting]
        if grant.scoped { options.insert(.withSecurityScope) }
        let url = try URL(resolvingBookmarkData: grant.bookmark, options: options,
                          relativeTo: nil, bookmarkDataIsStale: &stale)
        let file = try RendererLocalFile(url: url, id: id)
        guard try file.identity() == grant.identity else { throw Failure.changed }
        return file
    }

    func read(offset: Int, count: Int) throws -> Data {
        guard (0...reference.size).contains(offset), count >= 0 else { throw Failure.invalidOffset }
        try checkUnchanged()
        var data = Data(count: min(count, reference.size - offset))
        let expectedCount = data.count
        if expectedCount > 0 {
            let actualCount = data.withUnsafeMutableBytes { bytes in
                read(into: bytes.baseAddress!, at: off_t(offset), count: expectedCount)
            }
            guard actualCount == expectedCount else { throw Failure.changed }
        }
        try checkUnchanged()
        return data
    }

    var textPageCount: Int {
        let stride = GuestFileAccessCall.textPageBytes
        return max(1, (reference.size + stride - 1) / stride)
    }

    // Boundaries move back together when a UTF-8 scalar spans two pages.
    // Reading at most three preceding bytes keeps random page access cheap.
    func textPreviewPage(_ index: Int) throws -> Data {
        guard reference.size <= GuestFileAccessCall.textPreviewBytes,
              (0..<textPageCount).contains(index) else { throw Failure.invalidOffset }
        let stride = GuestFileAccessCall.textPageBytes
        let start = index * stride
        let end = min(start + stride, reference.size)
        let base = max(0, start - 3)
        let data = try read(offset: base, count: end - base + 1)
        func boundary(_ offset: Int) -> Int {
            var pos = offset - base
            if offset == reference.size { return pos }
            while pos > max(0, offset - base - 3), data[pos] & 0xc0 == 0x80 { pos -= 1 }
            return pos
        }
        return data.subdata(in: boundary(start)..<boundary(end))
    }

    func documentURL() throws -> URL {
        try checkUnchanged()
        var original = stat()
        var current = stat()
        guard fstat(descriptor, &original) == 0, lstat(selectedURL.path, &current) == 0,
              original.st_dev == current.st_dev, original.st_ino == current.st_ino else {
            throw Failure.changed
        }
        return selectedURL
    }

    func image(thumbnail: Bool) throws -> Data? {
        guard reference.size <= 32 * 1024 * 1024 else { return nil }
        try checkUnchanged()
        var callbacks = CGDataProviderDirectCallbacks(
            version: 0, getBytePointer: nil, releaseBytePointer: nil,
            getBytesAtPosition: { info, buffer, position, count in
                guard let info else { return 0 }
                return Unmanaged<RendererLocalFile>.fromOpaque(info).takeUnretainedValue()
                    .read(into: buffer, at: position, count: count)
            }, releaseInfo: { info in
                if let info { Unmanaged<RendererLocalFile>.fromOpaque(info).release() }
            }
        )
        let info = Unmanaged.passRetained(self)
        guard let provider = CGDataProvider(directInfo: info.toOpaque(), size: off_t(reference.size), callbacks: &callbacks) else {
            info.release()
            throw Failure.unavailable
        }
        let result = RendererAttachmentThumbnail.image(from: provider, thumbnail: thumbnail)
        try checkUnchanged()
        return result
    }

    private func checkUnchanged() throws {
        var info = stat()
        guard fstat(descriptor, &info) == 0 else { throw Failure.unavailable }
        guard info.st_size == reference.size, info.st_mtimespec.tv_sec == modificationSeconds,
              info.st_mtimespec.tv_nsec == modificationNanoseconds else { throw Failure.changed }
    }

    private func read(into buffer: UnsafeMutableRawPointer, at offset: off_t, count: Int) -> Int {
        var total = 0
        while total < count {
            let received = pread(descriptor, buffer + total, count - total, offset + off_t(total))
            if received < 0 && errno == EINTR { continue }
            guard received > 0 else { break }
            total += received
        }
        return total
    }
}

nonisolated struct RendererUploadFile: Sendable {
    let file: RendererLocalFile
    let lease: RendererFileIO.Lease

    var reference: GuestFileImportReply.Reference { file.reference }

    func read(offset: Int, count: Int) async throws -> Data {
        try await lease.perform { try file.read(offset: offset, count: count) }
    }
}
