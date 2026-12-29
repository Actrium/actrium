import ActriumCore
import ActriumIPC
import Foundation

/// The Guest supplies only an operation and a live picker ID. Both URLs stay in the Host.
nonisolated final class RendererReferenceEdit: Sendable {
    struct Expired: Error {}
    private let deadline: UInt64
    private let directory: URL
    private let output: URL
    private let source: URL
    private let replacements: UInt64

    init(file: RendererLocalFile, request: String, deadline: UInt64) throws {
        self.deadline = deadline
        guard file.source == .pickedFile else { throw RendererLocalFile.Failure.unavailable }
        source = try file.documentURL()
        guard FileManager.default.isWritableFile(atPath: source.path) else {
            throw RendererLocalFile.Failure.unavailable
        }
        directory = try FileManager.default.url(
            for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: source, create: true
        )
        output = directory.appendingPathComponent("result")
        do {
            let now = DispatchTime.now().uptimeNanoseconds
            guard now < deadline else { throw Expired() }
            // Round up for the Rust watchdog. The final commit uses the exact IPC deadline.
            let remaining = (deadline - now - 1) / 1_000_000 + 1
            replacements = try stageReferenceText(
                sourcePath: source.path, outputPath: output.path, request: request, remainingMillis: remaining
            )
        } catch {
            Self.clean(directory)
            if DispatchTime.now().uptimeNanoseconds >= deadline { throw Expired() }
            throw error
        }
    }

    deinit { Self.clean(directory) }

    private static func clean(_ directory: URL) {
        do { try FileManager.default.removeItem(at: directory) }
        catch { NSLog("Could not remove the file edit staging directory (code %d).", (error as NSError).code) }
    }

    func commit(to file: RendererLocalFile) throws -> RendererLocalFile {
        guard try file.documentURL() == source else { throw RendererLocalFile.Failure.changed }
        guard DispatchTime.now().uptimeNanoseconds < deadline else { throw Expired() }
        _ = try FileManager.default.replaceItemAt(source, withItemAt: output)
        do { return try RendererLocalFile(url: source, id: file.reference.fileId) }
        catch { throw RendererLocalFile.Failure.savedButUnavailable }
    }

    func reply(for file: RendererLocalFile) throws -> String {
        let meta = file.reference
        var result: [String: Any] = [
            "fileId": meta.fileId.uuidString, "name": meta.name, "size": meta.size, "type": meta.type,
        ]
        if replacements > 0 { result["replacements"] = replacements }
        return String(decoding: try JSONSerialization.data(withJSONObject: result), as: UTF8.self)
    }
}
