import ActriumIPC
import Foundation

/// A snapshot of the original bytes, independent of the editor and preview rendering.
nonisolated struct TextFileEdit: Sendable {
    static let limit = 64 * 1024
    private static let bom = Data([0xef, 0xbb, 0xbf])
    private let file: RendererLocalFile
    private let original: Data
    private let lineEnding: String
    let text: String

    enum Failure: LocalizedError {
        case unsupported, tooLarge, readOnly, save

        var errorDescription: String? {
            switch self {
            case .unsupported: "Editing requires UTF-8 text with consistent line endings."
            case .tooLarge: "The file exceeds the 64 KiB editing limit. Shorten the text and try again."
            case .readOnly: "The original file is read-only."
            case .save: "Could not save the original file. Check permissions and available disk space."
            }
        }
    }

    static func supports(_ name: String) -> Bool {
        ["txt", "csv", "tsv", "xml", "yaml", "yml", "log", "jsonl", "toml", "ini", "md", "markdown", "json"]
            .contains((name as NSString).pathExtension.lowercased())
    }

    init(_ file: RendererLocalFile) throws {
        guard Self.supports(file.reference.name) else { throw Failure.unsupported }
        guard file.reference.size <= Self.limit else { throw Failure.tooLarge }
        let url = try file.documentURL()
        guard FileManager.default.isWritableFile(atPath: url.path) else { throw Failure.readOnly }
        let bytes = try file.read(offset: 0, count: file.reference.size)
        let body = bytes.dropFirst(bytes.starts(with: Self.bom) ? Self.bom.count : 0)
        guard let source = String(data: body, encoding: .utf8), !source.contains("\0") else {
            throw Failure.unsupported
        }
        let ending = source.contains("\r\n") ? "\r\n" : source.contains("\r") ? "\r" : "\n"
        let normalized = source.replacingOccurrences(of: ending, with: "\n")
        guard normalized.replacingOccurrences(of: "\n", with: ending).utf8.elementsEqual(source.utf8),
              !normalized.contains("\r") else { throw Failure.unsupported }
        self.file = file
        original = bytes
        lineEnding = ending
        text = normalized
    }

    func save(_ edited: String, attempt: Progress = Progress(totalUnitCount: 1)) throws -> RendererLocalFile {
        guard edited.utf8.count <= Self.limit else { throw Failure.tooLarge }
        guard !edited.contains("\0") else { throw Failure.unsupported }
        var bytes = original.starts(with: Self.bom) ? Self.bom : Data()
        bytes.append(contentsOf: edited.replacingOccurrences(of: "\n", with: lineEnding).utf8)
        guard bytes.count <= Self.limit else { throw Failure.tooLarge }
        let url = try file.documentURL()
        var error: NSError?
        var result: Result<RendererLocalFile, Error>?
        NSFileCoordinator().coordinate(writingItemAt: url, options: .forReplacing, error: &error) { target in
            result = Result { try replace(at: target, with: bytes, attempt: attempt) }
        }
        guard error == nil, let result else { throw Failure.save }
        return try result.get()
    }

    private func replace(at url: URL, with bytes: Data, attempt: Progress) throws -> RendererLocalFile {
        let manager = FileManager.default
        guard manager.isWritableFile(atPath: url.path) else { throw Failure.readOnly }
        let folder = try manager.url(for: .itemReplacementDirectory, in: .userDomainMask,
                                     appropriateFor: url, create: true)
        defer { try? manager.removeItem(at: folder) }
        let temporary = folder.appendingPathComponent("edited")
        try bytes.write(to: temporary)
        guard try file.read(offset: 0, count: Self.limit) == original, try file.documentURL() == url else {
            throw RendererLocalFile.Failure.changed
        }
        // File coordination can outlive the tab or its IPC request.
        guard !attempt.isCancelled else { throw CancellationError() }
        if bytes == original { return file }
        _ = try manager.replaceItemAt(url, withItemAt: temporary)
        let updated = try RendererLocalFile(url: url, fileId: file.reference.fileId)
        guard updated.reference.size == bytes.count, try updated.read(offset: 0, count: Self.limit) == bytes else {
            throw RendererLocalFile.Failure.changed
        }
        return updated
    }
}
