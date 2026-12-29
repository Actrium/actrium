import ActriumCore
import ActriumIPC
import PDFKit
import AppKit
import PhotosUI
import UniformTypeIdentifiers

@MainActor
final class RendererFileImport {
    private struct Manifest: Decodable {
        struct Module: Decodable { let rpc: [String]? }
        let hostModules: [String: Module]
    }

    private struct RequestIdentity: Decodable {
        let id: UUID
    }

    private struct Pending {
        let id: UUID
        let reloadKey: Int
        let window: NSWindow
        let authorizedWindow: () -> NSWindow?
        let picker: any FileImportPicking
        let task: Task<Void, Never>
        let complete: (GuestFileImportReply) -> Void
    }

    private struct PendingAccess {
        let reloadKey: Int
        let task: Task<Void, Never>
        let timeout: Task<Void, Never>
    }

    enum PreviewFailure: LocalizedError {
        case inactive, busy, undeclared, revoked, unsupported

        var errorDescription: String? {
            switch self {
            case .inactive: "Switch to the attachment's tab before previewing it."
            case .busy: "Close the current dialog before previewing another attachment."
            case .undeclared: "The application did not declare file preview."
            case .revoked: "File access was revoked. Select the attachment again."
            case .unsupported: "This file type is not supported for preview."
            }
        }
    }

    var previewWindow: ((UUID, Int) throws -> NSWindow)?
    private let reopen: (URL, UUID) throws -> RendererLocalFile
    private let makePicker: () -> any FileImportPicking
    private let timeout: TimeInterval
    private let fileIO: RendererFileIO
    private(set) var nativePreviews: [UUID: GuestNativePreview] = [:]
    private var pending: [UUID: Pending] = [:]
    private var references: [UUID: (reloadKey: Int, files: [UUID: RendererLocalFile])] = [:]
    private var accesses: [UUID: [UUID: PendingAccess]] = [:]

    convenience init() {
        self.init(makePicker: { NativeFilePicker() })
    }

    init(
        timeout: TimeInterval = TimeInterval(GuestFileImportCall.timeoutSeconds),
        fileIO: RendererFileIO = RendererFileIO(),
        reopen: @escaping (URL, UUID) throws -> RendererLocalFile = { try RendererLocalFile(url: $0, id: $1) },
        makePicker: @escaping () -> any FileImportPicking
    ) {
        self.timeout = timeout
        self.fileIO = fileIO
        self.reopen = reopen
        self.makePicker = makePicker
    }

    static func isDeclared(manifest: String?, permissions: [String]) -> Bool {
        guard permissions.contains(GuestFileImportCall.capability) || permissions.contains("host:file-import"),
              let manifest, let usage = try? JSONDecoder().decode(Manifest.self, from: Data(manifest.utf8)) else {
            return false
        }
        return usage.hostModules["file-import"]?.rpc?.contains("pick") == true
    }

    static func declaresPreview(manifest: String?, permissions: [String]) -> Bool {
        guard permissions.contains(GuestFileImportCall.previewCapability) || permissions.contains("host:file-import"),
              let manifest, let usage = try? JSONDecoder().decode(Manifest.self, from: Data(manifest.utf8)) else {
            return false
        }
        return usage.hostModules["file-import"]?.rpc?.contains("openPreview") == true
    }

    static func isOfficeDocument(_ name: String) -> Bool {
        ["doc", "docx", "xls", "xlsx", "ppt", "pptx"].contains((name as NSString).pathExtension.lowercased())
    }

    func update(tabId: UUID, reloadKey: Int) {
        if let preview = nativePreviews[tabId], preview.reloadKey != reloadKey {
            nativePreviews.removeValue(forKey: tabId)?.finish()
        }
        if references[tabId]?.reloadKey != reloadKey { references.removeValue(forKey: tabId) }
        accesses[tabId]?.values.filter { $0.reloadKey != reloadKey }.forEach { $0.task.cancel() }
        guard let request = pending[tabId] else { return }
        if request.reloadKey != reloadKey || request.authorizedWindow() !== request.window {
            cancel(tabId: tabId)
        }
    }

    func close(tabId: UUID) {
        nativePreviews.removeValue(forKey: tabId)?.finish()
        references.removeValue(forKey: tabId)
        accesses[tabId]?.values.forEach { $0.task.cancel() }
        cancel(tabId: tabId)
    }

    func file(_ id: UUID, tabId: UUID, reloadKey: Int) throws -> RendererLocalFile {
        guard let scope = references[tabId], scope.reloadKey == reloadKey, let file = scope.files[id] else {
            throw RendererLocalFile.Failure.unavailable
        }
        return file
    }

    func editReference(
        _ id: UUID, tabId: UUID, reloadKey: Int, request: String, deadline: UInt64, authorized: () -> Bool
    ) async throws -> String {
        guard authorized() else { throw PreviewFailure.revoked }
        let selected = try file(id, tabId: tabId, reloadKey: reloadKey)
        let lease = try fileIO.reserve(tabId: tabId)
        let edit = try await lease.perform { try RendererReferenceEdit(file: selected, request: request, deadline: deadline) }

        // A release, reload, concurrent edit or permission change can race staging.
        try Task.checkCancellation()
        guard authorized(), try file(id, tabId: tabId, reloadKey: reloadKey) === selected else {
            throw PreviewFailure.revoked
        }
        let url = try edit.commit(to: selected)
        // The old descriptor now points at the replaced file, even if reopening fails.
        references[tabId]?.files.removeValue(forKey: id)
        let updated: RendererLocalFile
        do { updated = try reopen(url, id) }
        catch { throw RendererLocalFile.Failure.savedButUnavailable }
        references[tabId]?.files[id] = updated
        return try edit.reply(for: updated)
    }

    func uploadFile(_ id: UUID, tabId: UUID, reloadKey: Int) throws -> RendererUploadFile {
        let selected = try file(id, tabId: tabId, reloadKey: reloadKey)
        return RendererUploadFile(file: selected, lease: try fileIO.reserve(tabId: tabId))
    }

    func hasPendingAccess(_ tabId: UUID) -> Bool { accesses[tabId] != nil }

    func startAccess(
        _ call: GuestFileAccessCall, tabId: UUID,
        deliver: @escaping (GuestFileAccessReply, RendererFileIO.Lease) async -> Void,
        immediate: (GuestFileAccessReply) -> Void
    ) {
        guard accesses[tabId]?[call.id] == nil else { return }
        if call.operation == .previewLayout, let placement = call.placement, placement.top == nil {
            if nativePreviews[tabId]?.matches(fileId: call.fileId, reloadKey: call.reloadKey, session: placement.session) == true {
                nativePreviews.removeValue(forKey: tabId)?.finish()
            }
            immediate(.init(id: call.id))
            return
        }
        if call.operation == .release {
            if references[tabId]?.reloadKey == call.reloadKey {
                if nativePreviews[tabId]?.fileId == call.fileId {
                    nativePreviews.removeValue(forKey: tabId)?.finish()
                }
                references[tabId]?.files.removeValue(forKey: call.fileId)
            }
            immediate(.init(id: call.id))
            return
        }
        do {
            let selected = try file(call.fileId, tabId: tabId, reloadKey: call.reloadKey)
            let lease = try fileIO.reserve(tabId: tabId)
            if call.operation == .previewLayout {
                try beginNativePreview(call, file: selected, tabId: tabId)
            }
            let task = Task {
                defer {
                    // Keep quota through delivery even if the reply waits in the IPC queue.
                    withExtendedLifetime(lease) {}
                    finishAccess(tabId: tabId, id: call.id)
                }
                let response = await readAccess(call, tabId: tabId, selected: selected, lease: lease)
                guard !Task.isCancelled else { return }
                await deliver(response, lease)
            }
            let timeout = Task { [weak self] in
                do { try await Task.sleep(for: .seconds(GuestFileAccessCall.timeoutSeconds)) }
                catch { return }
                self?.cancelAccess(.init(id: call.id, reloadKey: call.reloadKey), tabId: tabId)
            }
            accesses[tabId, default: [:]][call.id] = PendingAccess(reloadKey: call.reloadKey, task: task, timeout: timeout)
        } catch {
            immediate(.init(id: call.id, error: error.localizedDescription))
        }
    }

    func cancelAccess(_ call: GuestFileAccessCall.Cancellation, tabId: UUID) {
        guard let access = accesses[tabId]?[call.id], access.reloadKey == call.reloadKey else { return }
        access.task.cancel()
    }

    private func finishAccess(tabId: UUID, id: UUID) {
        accesses[tabId]?.removeValue(forKey: id)?.timeout.cancel()
        if accesses[tabId]?.isEmpty == true { accesses.removeValue(forKey: tabId) }
    }

    private func readAccess(
        _ call: GuestFileAccessCall, tabId: UUID, selected: RendererLocalFile, lease: RendererFileIO.Lease
    ) async -> GuestFileAccessReply {
        do {
            if call.operation == .pdfPage {
                guard (selected.reference.name as NSString).pathExtension.lowercased() == "pdf",
                      let index = call.offset else { throw PreviewFailure.unsupported }
                _ = try authorizedPreviewWindow(call, tabId: tabId)
                let page = try await lease.perform {
                    let url = try selected.documentURL()
                    let rendered = try GuestPDFPage(document: PDFDocument(url: url), index: index)
                    _ = try selected.documentURL()
                    return rendered
                }
                _ = try authorizedPreviewWindow(call, tabId: tabId)
                return .init(id: call.id, data: page.jpeg,
                             page: .init(count: page.count, width: page.width, height: page.height))
            }
            if call.operation == .previewLayout {
                try await showNativePreview(call, tabId: tabId, selected: selected, lease: lease)
                return .init(id: call.id)
            }
            if call.operation == .preview || call.operation == .external {
                let name = selected.reference.name
                let ext = (name as NSString).pathExtension.lowercased()
                if call.operation == .preview, ["txt", "md", "markdown", "json"].contains(ext) {
                    return try await textPreview(call, tabId: tabId, selected: selected, lease: lease)
                }
                let url = try await lease.perform { try selected.documentURL() }
                _ = try authorizedPreviewWindow(call, tabId: tabId)
                guard call.operation == .external || !(Self.isOfficeDocument(name) || GuestVideo.supports(name))
                else { throw PreviewFailure.unsupported }
                try Self.openExternal(url)
                return .init(id: call.id)
            }
            let data = try await lease.perform { () throws -> Data? in
                switch call.operation {
                case .read: try selected.read(offset: call.offset ?? -1, count: GuestFileAccessCall.chunkBytes)
                case .image, .thumbnail: try selected.image(thumbnail: call.operation == .thumbnail)
                case .release, .preview, .pdfPage, .previewLayout, .external: nil
                }
            }
            guard try file(call.fileId, tabId: tabId, reloadKey: call.reloadKey) === selected else {
                throw RendererLocalFile.Failure.changed
            }
            let version = call.operation == .read && selected.source == .pickedFile ? selected.version : nil
            return .init(id: call.id, data: data, version: version)
        } catch {
            return .init(id: call.id, error: error.localizedDescription)
        }
    }

    private func textPreview(
        _ call: GuestFileAccessCall, tabId: UUID, selected: RendererLocalFile, lease: RendererFileIO.Lease
    ) async throws -> GuestFileAccessReply {
        _ = try authorizedPreviewWindow(call, tabId: tabId)
        let name = selected.reference.name
        guard selected.reference.size <= GuestFileAccessCall.textPreviewBytes else {
            return .init(id: call.id, previewName: name)
        }
        let bytes = try await lease.perform { try selected.textPreviewPage(call.offset ?? 0) }
        _ = try authorizedPreviewWindow(call, tabId: tabId)
        guard try file(call.fileId, tabId: tabId, reloadKey: call.reloadKey) === selected else {
            throw RendererLocalFile.Failure.changed
        }
        return .init(id: call.id, data: bytes, previewName: name,
                     textPageCount: selected.textPageCount > 1 ? selected.textPageCount : nil,
                     version: selected.version)
    }

    private func authorizedPreviewWindow(_ call: GuestFileAccessCall, tabId: UUID) throws -> NSWindow {
        try Task.checkCancellation()
        _ = try file(call.fileId, tabId: tabId, reloadKey: call.reloadKey)
        guard let window = try previewWindow?(tabId, call.reloadKey) else { throw PreviewFailure.inactive }
        guard window.attachedSheet == nil else { throw PreviewFailure.busy }
        return window
    }

    private func beginNativePreview(_ call: GuestFileAccessCall, file: RendererLocalFile, tabId: UUID) throws {
        guard let placement = call.placement, placement.isValid, let top = placement.top,
              Self.isOfficeDocument(file.reference.name) || GuestVideo.supports(file.reference.name) else { throw PreviewFailure.unsupported }
        _ = try authorizedPreviewWindow(call, tabId: tabId)
        nativePreviews.removeValue(forKey: tabId)?.finish()
        nativePreviews[tabId] = GuestNativePreview(fileId: call.fileId, reloadKey: call.reloadKey,
                                                 session: placement.session, top: top)
    }

    private func showNativePreview(
        _ call: GuestFileAccessCall, tabId: UUID, selected: RendererLocalFile, lease: RendererFileIO.Lease
    ) async throws {
        guard let placement = call.placement, let preview = nativePreviews[tabId],
              preview.matches(fileId: call.fileId, reloadKey: call.reloadKey, session: placement.session) else {
            throw CancellationError()
        }
        do {
            let url = try await lease.perform { try selected.documentURL() }
            let player = GuestVideo.supports(selected.reference.name) ? try await GuestVideo.player(for: url) : nil
            if player != nil { _ = try await lease.perform { try selected.documentURL() } }
            guard nativePreviews[tabId] === preview else { throw CancellationError() }
            let window = try authorizedPreviewWindow(call, tabId: tabId)
            guard let surface = ViewBridgeCoordinatorManager.shared.existingRendererSurface(for: tabId),
                  surface.window === window, surface.isFocusedTab, surface.allowsInput else {
                throw PreviewFailure.inactive
            }
            if let player {
                preview.showVideo(player, on: surface)
            } else {
                try preview.show(url, on: surface)
            }
        } catch {
            if nativePreviews[tabId] === preview { nativePreviews.removeValue(forKey: tabId)?.finish() }
            throw error
        }
    }

    private static let externalExtensions: Set<String> = [
        "pdf", "txt", "md", "markdown", "json", "csv", "tsv", "rtf",
        "odt", "ods", "odp", "pages", "numbers", "key", "epub",
        "mp3", "m4a", "aac", "wav", "flac", "ogg", "opus", "aif",
        "aiff", "zip", "7z", "rar", "tar", "gz", "tgz", "bz2",
        "xz",
    ]

    static func allowsExternalPreview(_ name: String) -> Bool {
        isOfficeDocument(name) || GuestVideo.supports(name) || externalExtensions.contains((name as NSString).pathExtension.lowercased())
    }

    private static func openExternal(_ url: URL) throws {
        guard allowsExternalPreview(url.lastPathComponent) else { throw PreviewFailure.unsupported }
        let type = try url.resourceValues(forKeys: [.contentTypeKey]).contentType
        guard !FileManager.default.isExecutableFile(atPath: url.path),
              type?.conforms(to: .executable) != true, type?.conforms(to: .script) != true,
              type?.conforms(to: .diskImage) != true, type?.conforms(to: .html) != true,
              NSWorkspace.shared.urlForApplication(toOpen: url) != nil,
              NSWorkspace.shared.open(url) else {
            throw NSError(domain: NSCocoaErrorDomain, code: NSFileReadUnsupportedSchemeError,
                          userInfo: [NSLocalizedDescriptionKey: "No suitable application can open this document."])
        }
    }

    func cancel(tabId: UUID, message: String = "The file selection was cancelled.") {
        guard let request = pending.removeValue(forKey: tabId) else { return }
        request.task.cancel()
        request.picker.cancel()
        request.complete(GuestFileImportReply(id: request.id, error: message))
    }

    func reply(
        to json: String, tabId: UUID, authorizedWindow: @escaping (Int) -> NSWindow?
    ) async throws -> String? {
        let data = Data(json.utf8)
        guard data.count <= GuestFileImportCall.maxRequestBytes else {
            AppLogger.reactNative.warning("Rejected an oversized file import request.")
            let identity = try JSONDecoder().decode(RequestIdentity.self, from: data)
            return try GuestFileImportReply(
                id: identity.id, error: "The file import request exceeds 32 KiB."
            ).encodedJSON()
        }
        let call = try JSONDecoder().decode(GuestFileImportCall.self, from: data)
        let reply = await pick(call, tabId: tabId) { authorizedWindow(call.reloadKey) }
        return try reply.encodedJSON()
    }

    private func pick(
        _ call: GuestFileImportCall, tabId: UUID, authorizedWindow: @escaping () -> NSWindow?
    ) async -> GuestFileImportReply {
        guard call.hasValidArguments, let window = authorizedWindow(), window.isKeyWindow else {
            return GuestFileImportReply(id: call.id, error: "File import is unavailable for this tab.")
        }
        guard window.attachedSheet == nil, pending[tabId] == nil else {
            return GuestFileImportReply(id: call.id, error: "A selection dialog is already open.")
        }
        let picker = makePicker()
        return await withCheckedContinuation { continuation in
            let task = Task {
                let reply = await select(call, tabId: tabId, picker: picker, window: window, authorizedWindow: authorizedWindow)
                finish(tabId: tabId, reply: reply)
            }
            pending[tabId] = Pending(
                id: call.id, reloadKey: call.reloadKey, window: window, authorizedWindow: authorizedWindow,
                picker: picker, task: task, complete: { continuation.resume(returning: $0) }
            )
            let requestId = call.id
            DispatchQueue.main.asyncAfter(deadline: .now() + timeout) { [weak self] in
                guard let self, self.pending[tabId]?.id == requestId else { return }
                self.cancel(tabId: tabId, message: "The file selection timed out.")
            }
        }
    }

    private func select(
        _ call: GuestFileImportCall, tabId: UUID, picker: any FileImportPicking, window: NSWindow,
        authorizedWindow: () -> NSWindow?
    ) async -> GuestFileImportReply {
        do {
            let files = try await picker.pick(call, in: window)
            try Task.checkCancellation()
            guard authorizedWindow() === window else {
                return GuestFileImportReply(id: call.id, error: "File import authorization changed.")
            }
            if call.reference == true {
                let selected: [RendererLocalFile] = files.compactMap { if case .reference(let file) = $0 { file } else { nil } }
                try register(selected, tabId: tabId, reloadKey: call.reloadKey)
                return GuestFileImportReply(id: call.id, references: selected.map(\.reference))
            }
            let originals: [GuestFileImportReply.File] = files.compactMap { if case .inline(let file) = $0 { file } else { nil } }
            return GuestFileImportReply(id: call.id, files: originals)
        } catch {
            let message = (error as? NativeFilePicker.Failure)?.errorDescription
                ?? (error as? RendererLocalFile.Failure)?.errorDescription ?? "Could not read the selected items."
            return GuestFileImportReply(id: call.id, error: message)
        }
    }

    func restoreOriginal(_ grant: String, id: UUID, tabId: UUID, reloadKey: Int,
                         authorized: () -> Bool) async throws -> RendererLocalFile {
        let lease = try fileIO.reserve(tabId: tabId)
        let restored = try await lease.perform { try RendererLocalFile.restore(grant, id: id) }
        guard authorized() else { throw PreviewFailure.revoked }
        if let scope = references[tabId], scope.reloadKey == reloadKey, let live = scope.files[id] {
            guard live.source == .pickedFile else { throw PreviewFailure.revoked }
            return live
        }
        try register([restored], tabId: tabId, reloadKey: reloadKey)
        return restored
    }

    func forgetOriginal(_ id: UUID, tabId: UUID, reloadKey: Int) {
        guard references[tabId]?.reloadKey == reloadKey,
              references[tabId]?.files[id]?.source == .pickedFile else { return }
        if nativePreviews[tabId]?.fileId == id { nativePreviews.removeValue(forKey: tabId)?.finish() }
        references[tabId]?.files.removeValue(forKey: id)
    }

    func registerStored(_ url: URL, tabId: UUID, reloadKey: Int) throws -> String {
        let file = try RendererLocalFile(url: url, source: .storedCopy)
        try register([file], tabId: tabId, reloadKey: reloadKey)
        return file.reference.fileId.uuidString
    }

    private func register(_ files: [RendererLocalFile], tabId: UUID, reloadKey: Int) throws {
        var current = references[tabId]?.reloadKey == reloadKey ? references[tabId]?.files ?? [:] : [:]
        guard files.count <= 64 - current.count else { throw RendererLocalFile.Failure.tooManyOpenFiles }
        for file in files { current[file.reference.fileId] = file }
        references[tabId] = (reloadKey, current)
    }

    private func finish(tabId: UUID, reply: GuestFileImportReply) {
        guard pending[tabId]?.id == reply.id else { return }
        pending.removeValue(forKey: tabId)?.complete(reply)
    }
}

nonisolated enum SelectedGuestFile: Sendable {
    case inline(GuestFileImportReply.File)
    case reference(RendererLocalFile)

    var inlineSize: Int {
        if case .inline(let file) = self { return file.data.count }
        return 0
    }
}

@MainActor
protocol FileImportPicking: AnyObject {
    func pick(_ call: GuestFileImportCall, in window: NSWindow) async throws -> [SelectedGuestFile]
    func cancel()
}

@MainActor
private final class NativeFilePicker: FileImportPicking {
    private typealias File = SelectedGuestFile
    private static let maxCount = 10
    private var cancelPresentation: (() -> Void)?
    private var loadingPhoto: CheckedContinuation<File, Error>?
    private var photoProgress: Progress?
    private var readingFiles: Task<[File], Error>?

    func cancel() {
        cancelPresentation?()
        readingFiles?.cancel()
        let progress = photoProgress
        // Consume the continuation first so a late provider callback cannot resume it twice.
        finishPhoto(.failure(CancellationError()))
        progress?.cancel()
    }

    nonisolated enum Failure: LocalizedError {
        case tooManyFiles, tooLarge, unsupportedFilter, unreadableItem

        var errorDescription: String? {
            switch self {
            case .tooManyFiles: return "Select at most 10 attachments at a time."
            case .tooLarge: return "Selected attachments exceed the 7 MiB limit."
            case .unsupportedFilter: return "The requested file type filter is invalid."
            case .unreadableItem: return "Could not read a selected item."
            }
        }
    }

    func pick(_ call: GuestFileImportCall, in window: NSWindow) async throws -> [SelectedGuestFile] {
        try Task.checkCancellation()
        switch call.source {
        case .files: return try await pickFiles(call, in: window)
        case .photos: return try await pickPhotos(call, in: window)
        }
    }

    private func pickFiles(_ call: GuestFileImportCall, in window: NSWindow) async throws -> [File] {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = call.multiple
        panel.allowedContentTypes = try call.accept.map(Self.contentType)
        cancelPresentation = { panel.cancel(nil) }
        defer { cancelPresentation = nil }
        guard await panel.beginSheetModal(for: window) == .OK else { return [] }
        try Task.checkCancellation()
        let urls = panel.urls
        guard urls.count <= Self.maxCount else { throw Failure.tooManyFiles }
        let reference = call.reference == true
        let reading = Task.detached {
            var remaining = GuestFileImportCall.maxBytes
            return try urls.map { url in
                try Task.checkCancellation()
                let file = try Self.selectedFile(url, reference: reference, limit: remaining)
                remaining -= file.inlineSize
                return file
            }
        }
        readingFiles = reading
        defer { readingFiles = nil }
        return try await reading.value
    }

    private func pickPhotos(_ call: GuestFileImportCall, in window: NSWindow) async throws -> [File] {
        var configuration = PHPickerConfiguration()
        configuration.filter = .images
        configuration.preferredAssetRepresentationMode = .current
        configuration.selectionLimit = call.multiple ? Self.maxCount : 1
        if call.multiple { configuration.selection = .ordered }
        let picker = PHPickerViewController(configuration: configuration)
        let selection = PhotoSelection()
        cancelPresentation = { selection.cancel() }
        defer { cancelPresentation = nil }
        let results = await selection.select(with: picker, in: window)
        try Task.checkCancellation()
        guard results.count <= Self.maxCount else { throw Failure.tooManyFiles }
        var files: [File] = []
        var remaining = GuestFileImportCall.maxBytes
        for result in results {
            let file = try await loadPhoto(result.itemProvider, reference: call.reference == true, limit: remaining)
            files.append(file)
            remaining -= file.inlineSize
        }
        return files
    }

    private func loadPhoto(_ provider: NSItemProvider, reference: Bool, limit: Int) async throws -> File {
        try Task.checkCancellation()
        guard let type = provider.registeredTypeIdentifiers.first(where: { UTType($0)?.conforms(to: .image) == true }) else {
            throw Failure.unreadableItem
        }
        return try await withCheckedThrowingContinuation { continuation in
            loadingPhoto = continuation
            photoProgress = provider.loadFileRepresentation(forTypeIdentifier: type) { [weak self] url, error in
                let result = Result {
                    if let error { throw error }
                    guard let url else { throw Failure.unreadableItem }
                    // Open the descriptor before the provider removes its temporary file.
                    return try Self.selectedFile(url, reference: reference, limit: limit, type: UTType(type), source: .photo)
                }
                Task { @MainActor in self?.finishPhoto(result) }
            }
        }
    }

    private func finishPhoto(_ result: Result<File, Error>) {
        let continuation = loadingPhoto
        loadingPhoto = nil
        photoProgress = nil
        continuation?.resume(with: result)
    }

    nonisolated private static func contentType(for filter: String) throws -> UTType {
        switch filter {
        case "*/*": return .item
        case "image/*": return .image
        case "audio/*": return .audio
        case "video/*": return .movie
        default:
            let type = filter.hasPrefix(".")
                ? UTType(filenameExtension: String(filter.dropFirst()))
                : UTType(mimeType: filter)
            guard let type else { throw Failure.unsupportedFilter }
            return type
        }
    }

    nonisolated private static func selectedFile(
        _ url: URL, reference: Bool, limit: Int, type: UTType? = nil, source: RendererLocalFile.Source = .pickedFile
    ) throws -> File {
        if reference { return .reference(try RendererLocalFile(url: url, type: type, source: source)) }
        return .inline(try readFile(url, limit: limit))
    }

    nonisolated private static func readFile(_ url: URL, limit: Int) throws -> GuestFileImportReply.File {
        try Task.checkCancellation()
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }

        let fd = open(url.path, O_RDONLY | O_NOFOLLOW | O_NONBLOCK)
        guard fd >= 0 else { throw Failure.unreadableItem }
        let handle = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        var info = stat()
        guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG else { throw Failure.unreadableItem }
        guard info.st_size <= limit else { throw Failure.tooLarge }

        var bytes = Data()
        while let block = try handle.read(upToCount: min(64 * 1024, limit - bytes.count + 1)), !block.isEmpty {
            try Task.checkCancellation()
            guard block.count <= limit - bytes.count else { throw Failure.tooLarge }
            bytes.append(block)
        }
        let image = RendererAttachmentThumbnail.inspect(data: bytes, fileExtension: url.pathExtension)
        return .init(name: url.lastPathComponent, data: bytes, thumbnail: image.thumbnail, canPreview: image.canPreview)
    }
}

@MainActor
private final class PhotoSelection: NSObject, PHPickerViewControllerDelegate {
    private var results: [PHPickerResult] = []
    private var sheet: NSWindow?

    func cancel() {
        if let sheet { sheet.sheetParent?.endSheet(sheet) }
    }

    func select(with picker: PHPickerViewController, in window: NSWindow) async -> [PHPickerResult] {
        let sheet = NSWindow(contentViewController: picker)
        self.sheet = sheet
        defer { self.sheet = nil }
        sheet.title = "Choose Photos"
        sheet.setContentSize(NSSize(width: 640, height: 480))
        picker.delegate = self
        _ = await window.beginSheet(sheet)
        picker.delegate = nil
        return results
    }

    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        self.results = results
        if let sheet = picker.view.window {
            sheet.sheetParent?.endSheet(sheet)
        }
    }
}
