import Foundation

public struct GuestFileExportCall: Codable, Sendable {
    public static let capability = "host:file-export.save"
    public static let requestEvent = "com.actrium.fileExport.request"
    public static let responseEvent = "com.actrium.fileExport.response"
    public static let dialogTimeoutSeconds = 300
    public static let maxBytes = 256 * 1024
    public static let maxBase64Bytes = ((maxBytes + 2) / 3) * 4

    public let id: UUID
    public let reloadKey: Int
    public let name: String
    public let data: Data

    public let action: String
    public let fileId: UUID?
    public let transfer: Int
    public let offset: Int

    public init(reloadKey: Int, request: String) throws {
        struct Input: Decodable {
            let action: String
            let name: String?
            let fileId: UUID?
            let base64: Data?
            let transfer: Int?
            let offset: Int?
        }
        guard request.utf8.count <= Self.maxBase64Bytes + 4096 else { throw CocoaError(.fileReadTooLarge) }
        let input = try JSONDecoder().decode(Input.self, from: Data(request.utf8))
        id = UUID()
        self.reloadKey = reloadKey
        name = input.name ?? ""
        action = input.action
        fileId = input.fileId
        transfer = input.transfer ?? -1
        offset = input.offset ?? -1
        data = input.base64 ?? Data()
        guard hasValidArguments else { throw CocoaError(.fileWriteInvalidFileName) }
    }

    public static func validName(_ name: String) -> Bool {
        (1...255).contains(name.utf8.count) && name != "." && name != ".." &&
            !name.contains("/") && !name.contains("\\") &&
            name.rangeOfCharacter(from: .controlCharacters) == nil
    }

    public var hasValidArguments: Bool {
        guard reloadKey >= 0, data.count <= Self.maxBytes else { return false }
        switch action {
        case "reference": return fileId != nil && data.isEmpty
        case "abort": return transfer > 0 && data.isEmpty
        case "write": return transfer > 0 && offset >= 0 && !data.isEmpty
        case "finish": return Self.validName(name) && offset >= 0 && transfer > 0 && data.isEmpty
        default: return false
        }
    }
}

/// One private spool per document. Its lifetime follows the document or the save dialog.
public final class GuestExportSpool: Sendable {
    public let url: URL
    public let transfer: Int
    public let reloadKey: Int

    public init(_ call: GuestFileExportCall) throws {
        transfer = call.transfer
        reloadKey = call.reloadKey
        url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        guard FileManager.default.createFile(atPath: url.path, contents: nil, attributes: [.posixPermissions: 0o600])
        else { throw CocoaError(.fileWriteUnknown) }
    }

    deinit {
        do { try FileManager.default.removeItem(at: url) }
        catch { NSLog("Could not remove the export spool: %@", error.localizedDescription) }
    }

    public func matches(_ call: GuestFileExportCall) -> Bool {
        transfer == call.transfer && reloadKey == call.reloadKey
    }

    public static func forRequest(_ call: GuestFileExportCall, existing: GuestExportSpool?) throws -> GuestExportSpool {
        if let existing, existing.matches(call) { return existing }
        // Only a new first chunk or an empty file may supersede an abandoned transfer.
        guard call.offset == 0 else { throw CocoaError(.fileWriteUnknown) }
        return try GuestExportSpool(call)
    }

    public enum Failure: LocalizedError {
        case tooLarge
        public var errorDescription: String? { "Generated file exceeds the 256 MiB staging limit." }
    }

    private static let maxStagedBytes = 256 * 1024 * 1024

    public func append(_ call: GuestFileExportCall) throws {
        guard call.hasValidArguments, matches(call),
              call.action == "write" || call.action == "finish" else { throw CocoaError(.fileWriteUnknown) }
        guard call.offset <= Self.maxStagedBytes - call.data.count else {
            throw Failure.tooLarge
        }
        let file = try FileHandle(forWritingTo: url)
        guard try file.seekToEnd() == UInt64(call.offset) else { throw CocoaError(.fileWriteUnknown) }
        try file.write(contentsOf: call.data)
        try file.close()
    }
}

public struct GuestFileExportReply: Codable, Sendable {
    public let id: UUID
    public let saved: Bool
    public let error: String?

    public init(id: UUID, saved: Bool = false, error: String? = nil) {
        self.id = id
        self.saved = saved
        self.error = error
    }
}
