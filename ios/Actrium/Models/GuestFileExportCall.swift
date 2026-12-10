import Foundation

/// Mirrors `GuestFileExportCall` from the ActriumIPC package. ActriumIPC only
/// targets macOS, so the iOS app keeps its own copy of these pure Foundation
/// validation rules; keep the two definitions in sync.
struct GuestFileExportCall {
    static let capability = "host:file-export.save"
    static let dialogTimeoutSeconds = 300
    static let maxBytes = 7 * 1024 * 1024
    static let maxBase64Bytes = ((maxBytes + 2) / 3) * 4

    let reloadKey: Int
    let name: String
    let data: Data

    var hasValidArguments: Bool {
        reloadKey >= 0 && (1...255).contains(name.utf8.count) &&
            name != "." && name != ".." &&
            !name.contains("/") && !name.contains("\\") &&
            name.rangeOfCharacter(from: .controlCharacters) == nil &&
            data.count <= Self.maxBytes
    }
}
