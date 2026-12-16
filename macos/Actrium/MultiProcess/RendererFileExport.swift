import ActriumIPC
import AppKit

@MainActor
final class RendererFileExport {
    private struct Pending {
        let id: UUID
        let reloadKey: Int
        let window: NSWindow
        let authorizedWindow: (Int) -> NSWindow?
        let panel: NSSavePanel
    }

    private var spools: [UUID: GuestExportSpool] = [:]
    private var pending: [UUID: Pending] = [:]

    static func isDeclared(manifest: String?, permissions: [String]) -> Bool {
        struct Module: Decodable { let rpc: [String]? }
        struct Manifest: Decodable { let hostModules: [String: Module] }
        guard permissions.contains(GuestFileExportCall.capability) || permissions.contains("host:file-export"),
              let manifest, let usage = try? JSONDecoder().decode(Manifest.self, from: Data(manifest.utf8)) else {
            return false
        }
        return usage.hostModules["file-export"]?.rpc?.contains("save") == true
    }

    func update(tabId: UUID, reloadKey: Int) {
        if spools[tabId]?.reloadKey != reloadKey { spools[tabId] = nil }
        guard let request = pending[tabId] else { return }
        if request.reloadKey != reloadKey || request.authorizedWindow(reloadKey) !== request.window {
            cancel(tabId: tabId)
        }
    }

    func cancel(tabId: UUID) {
        spools[tabId] = nil
        pending.removeValue(forKey: tabId)?.panel.cancel(nil)
    }

    func reply(
        to call: GuestFileExportCall, tabId: UUID,
        selectedFile: @escaping (UUID) throws -> RendererLocalFile,
        authorizedWindow: @escaping (Int) -> NSWindow?
    ) async -> GuestFileExportReply {
        if call.action == "abort", call.hasValidArguments {
            discard(call, tabId)
            return GuestFileExportReply(id: call.id)
        }
        guard call.hasValidArguments, let window = authorizedWindow(call.reloadKey), window.isKeyWindow else {
            discard(call, tabId)
            return GuestFileExportReply(id: call.id, error: "File export is unavailable for this tab or file.")
        }
        guard window.attachedSheet == nil, pending[tabId] == nil else {
            discard(call, tabId)
            return GuestFileExportReply(id: call.id, error: "A file dialog is already open.")
        }
        do {
            if let id = call.fileId, call.action == "reference" {
                let file = try selectedFile(id)
                return await present(call, tabId, window, .reference(file)) { key in
                    guard (try? selectedFile(id)) === file else { return nil }
                    return authorizedWindow(key)
                }
            }
            let spool = try GuestExportSpool.forRequest(call, existing: spools[tabId])
            try spool.append(call)
            if call.action == "write" {
                spools[tabId] = spool
                return GuestFileExportReply(id: call.id)
            }
            spools[tabId] = nil
            return await present(call, tabId, window, .generated(spool), authorizedWindow)
        } catch {
            discard(call, tabId)
            let message = (error as? GuestExportSpool.Failure)?.localizedDescription ?? "Could not prepare the export."
            return GuestFileExportReply(id: call.id, error: message)
        }
    }

    private func discard(_ call: GuestFileExportCall, _ tab: UUID) {
        if spools[tab]?.matches(call) == true { spools[tab] = nil }
    }

    private enum Source: Sendable {
        case reference(RendererLocalFile)
        case generated(GuestExportSpool)
    }

    private func present(
        _ call: GuestFileExportCall, _ tabId: UUID, _ window: NSWindow, _ source: Source,
        _ authorizedWindow: @escaping (Int) -> NSWindow?
    ) async -> GuestFileExportReply {
        let panel = NSSavePanel()
        switch source {
        case .reference(let file): panel.nameFieldStringValue = file.reference.name
        case .generated: panel.nameFieldStringValue = call.name
        }
        panel.canCreateDirectories = true
        let requestID = call.id
        pending[tabId] = Pending(
            id: requestID, reloadKey: call.reloadKey, window: window, authorizedWindow: authorizedWindow, panel: panel
        )
        DispatchQueue.main.asyncAfter(deadline: .now() + .seconds(GuestFileExportCall.dialogTimeoutSeconds)) { [weak self] in
            guard let self, self.pending[tabId]?.id == requestID else { return }
            self.cancel(tabId: tabId)
        }
        let response = await panel.beginSheetModal(for: window)
        guard pending[tabId]?.id == requestID else {
            return GuestFileExportReply(id: call.id, error: "The save dialog was closed or timed out.")
        }
        pending.removeValue(forKey: tabId)
        guard response == .OK, let url = panel.url else { return GuestFileExportReply(id: call.id) }
        guard authorizedWindow(call.reloadKey) === window else {
            return GuestFileExportReply(id: call.id, error: "File export authorization changed.")
        }
        return await Self.write(call, source: source, to: url)
    }

    private nonisolated static func copy(_ source: Source, to url: URL) throws {
        let manager = FileManager.default
        let folder = try manager.url(for: .itemReplacementDirectory, in: .userDomainMask,
                                     appropriateFor: url, create: true)
        defer {
            do { try manager.removeItem(at: folder) }
            catch { NSLog("Could not remove export staging directory: %@", error.localizedDescription) }
        }
        let target = folder.appendingPathComponent("export")
        switch source {
        case .generated(let spool):
            try manager.copyItem(at: spool.url, to: target)
        case .reference(let file):
            try Data().write(to: target)
            let output = try FileHandle(forWritingTo: target)
            var offset = 0
            repeat {
                let data = try file.read(offset: offset, count: GuestFileExportCall.maxBytes)
                try output.write(contentsOf: data)
                offset += data.count
            } while offset < file.reference.size
            try output.close()
        }
        if manager.fileExists(atPath: url.path) {
            _ = try manager.replaceItemAt(url, withItemAt: target)
        } else {
            try manager.moveItem(at: target, to: url)
        }
    }

    private nonisolated static func write(_ call: GuestFileExportCall, source: Source, to url: URL) async -> GuestFileExportReply {
        await Task.detached(priority: .userInitiated) {
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            do {
                try copy(source, to: url)
                return GuestFileExportReply(id: call.id, saved: true)
            } catch let error as CocoaError where error.code == .fileWriteOutOfSpace {
                return GuestFileExportReply(id: call.id, error: "There is not enough disk space to save the file.")
            } catch let error as CocoaError where error.code == .fileWriteNoPermission {
                return GuestFileExportReply(id: call.id, error: "The selected location does not allow writing this file.")
            } catch {
                return GuestFileExportReply(id: call.id, error: "Could not write the file to the selected location.")
            }
        }.value
    }
}
