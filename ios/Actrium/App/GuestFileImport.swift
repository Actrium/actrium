import ActriumCore
import Foundation
import PDFKit
import ImageIO
import PhotosUI
import QuickLook
import React
import UIKit
import UniformTypeIdentifiers

private let importLogger = AppLogger.reactNative
private let guestFileImportMaxBytes = 7 * 1024 * 1024
/// Reference picks keep bytes in the native cache and read them back in
/// chunks, so they are not bound by the inline base64 transfer limit.
private let guestFileImportMaxReferenceBytes = 64 * 1024 * 1024
private let guestFileImportMaxThumbnailBytes = 12 * 1024
private let guestFileImportMaxCount = 10

/// Visible to tests so the attachment cache can be seeded without presenting a
/// picker.
struct GuestImportedFile {
    let name: String
    let data: Data
    let thumbnail: Data?
    let canPreview: Bool
}

/// An immutable snapshot of one cached attachment for a Service upload. The
/// binding takes this value type once per send; chunk reads stay off the main
/// actor and a concurrent release cannot truncate an in-flight upload.
struct GuestUploadSnapshot: Sendable {
    let fileId: UUID
    let size: Int
    let data: Data

    func read(offset: Int, count: Int) throws -> Data {
        guard offset >= 0, count >= 0, offset <= size, count <= size - offset else {
            throw GuestFileImportFailure.unavailable
        }
        return data.subdata(in: offset..<(offset + count))
    }
}

private enum GuestFileImportFailure: LocalizedError {
    case invalidArguments
    case unavailable
    case tooManyFiles
    case tooLarge(Int)
    case unsupportedFilter
    case unreadableItem
    case cacheFull
    case unsupportedPreview
    case notAnImage
    case previewsBusy

    var errorDescription: String? {
        switch self {
        case .invalidArguments: "Invalid picker arguments."
        case .unavailable: "This attachment is unavailable in the current document."
        case .tooManyFiles: "Select at most 10 attachments at a time."
        case .tooLarge(let limit): "Selected attachments exceed the \(limit / (1024 * 1024)) MiB limit."
        case .unsupportedFilter: "The requested file type filter is invalid."
        case .unreadableItem: "Could not read a selected item."
        case .cacheFull: "The attachment cache is full. Remove an attachment or close an unused tab."
        case .unsupportedPreview: "This file type is not supported for preview."
        case .notAnImage: "This attachment has no image preview."
        case .previewsBusy: "Too many attachment previews are loading. Try again."
        }
    }
}

@objc(GuestFileImport)
final class GuestFileImportModule: NSObject {
    private struct CachedFile {
        let tabId: String
        /// Restored tabs can share a UUID across windows; attachments belong to
        /// the window that picked them.
        let windowId: String?
        let reloadKey: Int
        let name: String
        let data: Data
        let thumbnail: Data?
        let canPreview: Bool
        var storedURL: URL?
        var previewURL: URL?
        var interaction: UIDocumentInteractionController?
        var officeSource: GuestOfficePreview?
        var video: GuestVideoPreview?
        var preparation: Task<URL, Error>?
    }

    private static var cachedFiles: [UUID: CachedFile] = [:]
    private static var activePicker: GuestFileImportPicker?

    /// Serial queue so only one preview is decoded/encoded at a time. A view
    /// that mounts several large attachments must not decode them in parallel.
    private static let renderQueue = DispatchQueue(
        label: "io.actrium.guest-file-access.render", qos: .userInitiated
    )
    /// Caps the total number of in-flight preview renders: one active on
    /// `renderQueue` plus a bounded set waiting for it. Internal so tests can
    /// assert the rejection boundary.
    static let maxRendersInFlight = 4
    /// In-flight renders (active + queued). Mutated only on the main queue.
    private static var rendersInFlight = 0

    @objc(pick:reloadKey:source:accept:multiple:resolver:rejecter:)
    func pick(
        _ tabId: String, reloadKey: NSNumber, source: String, accept: [String], multiple: Bool,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        pickFiles(tabId, reloadKey: reloadKey, windowId: nil, source: source, accept: accept, multiple: multiple,
                  cache: false, resolve: resolve, reject: reject)
    }

    @objc(pickInWindow:reloadKey:windowId:source:accept:multiple:resolver:rejecter:)
    func pickInWindow(
        _ tabId: String, reloadKey: NSNumber, windowId: String,
        source: String, accept: [String], multiple: Bool,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        pickFiles(tabId, reloadKey: reloadKey, windowId: windowId, source: source, accept: accept, multiple: multiple,
                  cache: false, resolve: resolve, reject: reject)
    }

    @objc(pickCached:reloadKey:source:accept:multiple:resolver:rejecter:)
    func pickCached(
        _ tabId: String, reloadKey: NSNumber, source: String, accept: [String], multiple: Bool,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        pickFiles(tabId, reloadKey: reloadKey, windowId: nil, source: source, accept: accept, multiple: multiple,
                  cache: true, resolve: resolve, reject: reject)
    }

    @objc(pickCachedInWindow:reloadKey:windowId:source:accept:multiple:resolver:rejecter:)
    func pickCachedInWindow(
        _ tabId: String, reloadKey: NSNumber, windowId: String,
        source: String, accept: [String], multiple: Bool,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        pickFiles(tabId, reloadKey: reloadKey, windowId: windowId, source: source, accept: accept, multiple: multiple,
                  cache: true, resolve: resolve, reject: reject)
    }

    /// Reference picks keep the bytes in the attachment cache and return only
    /// `fileId` handles; the Guest reads them back through
    /// `accessFile`.
    @objc(pickReferenced:reloadKey:source:accept:multiple:resolver:rejecter:)
    func pickReferenced(
        _ tabId: String, reloadKey: NSNumber, source: String, accept: [String], multiple: Bool,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        pickFiles(tabId, reloadKey: reloadKey, windowId: nil, source: source, accept: accept, multiple: multiple,
                  cache: false, reference: true, resolve: resolve, reject: reject)
    }

    @objc(pickReferencedInWindow:reloadKey:windowId:source:accept:multiple:resolver:rejecter:)
    func pickReferencedInWindow(
        _ tabId: String, reloadKey: NSNumber, windowId: String,
        source: String, accept: [String], multiple: Bool,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        pickFiles(tabId, reloadKey: reloadKey, windowId: windowId, source: source, accept: accept, multiple: multiple,
                  cache: false, reference: true, resolve: resolve, reject: reject)
    }

    private func pickFiles(
        _ tabId: String, reloadKey: NSNumber, windowId: String?,
        source: String, accept: [String], multiple: Bool, cache: Bool, reference: Bool = false,
        resolve: @escaping RCTPromiseResolveBlock, reject: @escaping RCTPromiseRejectBlock
    ) {
        importLogger.notice(
            "[GuestFileImport] pick start tab=\(tabId) reload=\(reloadKey.intValue) "
                + "window=\(windowId ?? "nil") source=\(source) accept=\(accept) "
                + "multiple=\(multiple) cache=\(cache) reference=\(reference)"
        )
        guard !tabId.isEmpty, reloadKey.intValue >= 0,
              let pickerSource = GuestFileImportPicker.Source(rawValue: source),
              accept.count <= 32, accept.allSatisfy({ (1...128).contains($0.utf8.count) }),
              pickerSource == .files || accept.isEmpty else {
            importLogger.error(
                "[GuestFileImport] pick rejected: invalid arguments tab=\(tabId) "
                    + "reload=\(reloadKey.intValue) source=\(source) accept=\(accept)"
            )
            reject("invalid_file_import", GuestFileImportFailure.invalidArguments.localizedDescription, nil)
            return
        }
        let contentTypes: [UTType]
        do {
            contentTypes = try accept.map(Self.contentType)
        } catch {
            importLogger.error(
                "[GuestFileImport] pick rejected: unsupported filter accept=\(accept) "
                    + "error=\(error.localizedDescription)"
            )
            reject("invalid_file_import", error.localizedDescription, error as NSError)
            return
        }

        DispatchQueue.main.async {
            guard let window = Self.owningWindow(tabId: tabId, windowId: windowId, reloadKey: reloadKey.intValue) else {
                importLogger.error(
                    "[GuestFileImport] pick rejected: no owning window tab=\(tabId) "
                        + "window=\(windowId ?? "nil") reload=\(reloadKey.intValue)"
                )
                reject("file_import_failed", "A selection dialog is already open or the tab is unavailable.", nil)
                return
            }
            guard Self.activePicker == nil else {
                importLogger.error("[GuestFileImport] pick rejected: picker already active tab=\(tabId)")
                reject("file_import_failed", "A selection dialog is already open or the tab is unavailable.", nil)
                return
            }
            guard let presenter = Self.presenter(in: window) else {
                importLogger.error("[GuestFileImport] pick rejected: no presenter tab=\(tabId)")
                reject("file_import_failed", "A selection dialog is already open or the tab is unavailable.", nil)
                return
            }
            let picker = GuestFileImportPicker(
                source: pickerSource, contentTypes: contentTypes, multiple: multiple, presenter: presenter,
                maxBytes: reference ? guestFileImportMaxReferenceBytes : guestFileImportMaxBytes
            ) { result in
                Self.activePicker = nil
                switch result {
                case .failure(let error):
                    importLogger.error(
                        "[GuestFileImport] picker failed tab=\(tabId) error=\(error.localizedDescription)"
                    )
                    reject("file_import_failed", error.localizedDescription, error as NSError)
                case .success(let files):
                    importLogger.notice(
                        "[GuestFileImport] picker succeeded tab=\(tabId) count=\(files.count)"
                    )
                    // The picker can finish after a tab was closed or replaced.
                    // Do not let that late result allocate cache for a dead Guest.
                    guard Self.owningWindow(tabId: tabId, windowId: windowId, reloadKey: reloadKey.intValue) != nil else {
                        importLogger.error(
                            "[GuestFileImport] picker finished but owning window is gone tab=\(tabId) "
                                + "window=\(windowId ?? "nil") reload=\(reloadKey.intValue)"
                        )
                        reject("file_import_failed", GuestFileImportFailure.unavailable.localizedDescription, nil)
                        return
                    }
                    if reference || cache {
                        // Keep the caller's window scope: unscoped picks cache
                        // with a nil window id so the unscoped `accessFile`
                        // lookup can find them, and windowed picks stay scoped
                        // to that window for `accessFileInWindow`.
                        do {
                            let stored = try Self.cache(
                                files, tabId: tabId, reloadKey: reloadKey.intValue, windowId: windowId
                            )
                            importLogger.notice(
                                "[GuestFileImport] cached attachments tab=\(tabId) stored=\(stored.count) "
                                    + "reference=\(reference)"
                            )
                            resolve(["files": reference ? stored.map(Self.referenceItem) : stored])
                        } catch {
                            importLogger.error(
                                "[GuestFileImport] cache failed tab=\(tabId) "
                                    + "error=\(error.localizedDescription)"
                            )
                            reject("file_import_failed", error.localizedDescription, error as NSError)
                        }
                    } else {
                        importLogger.notice(
                            "[GuestFileImport] resolving inline files tab=\(tabId) count=\(files.count)"
                        )
                        resolve(["files": files.map { file in
                            Self.withThumbnail([
                                "name": file.name,
                                "base64": file.data.base64EncodedString(),
                            ], file.thumbnail)
                        }])
                    }
                }
            }
            Self.activePicker = picker
            picker.present()
        }
    }

    @objc(setPreviewLayout:reloadKey:fileId:placement:resolver:rejecter:)
    func setPreviewLayout(
        _ tabId: String, reloadKey: NSNumber, fileId: String, placement: NSDictionary,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        setVideo(tabId, reloadKey.intValue, nil, fileId, placement, resolve, reject)
    }

    @objc(setPreviewLayoutInWindow:reloadKey:windowId:fileId:placement:resolver:rejecter:)
    func setPreviewLayoutInWindow(
        _ tabId: String, reloadKey: NSNumber, windowId: String, fileId: String, placement: NSDictionary,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        setVideo(tabId, reloadKey.intValue, windowId, fileId, placement, resolve, reject)
    }

    private func setVideo(
        _ tabId: String, _ revision: Int, _ windowId: String?, _ fileId: String, _ placement: NSDictionary,
        _ resolve: @escaping RCTPromiseResolveBlock, _ reject: @escaping RCTPromiseRejectBlock
    ) {
        guard let id = UUID(uuidString: fileId), revision >= 0,
              let session = placement["session"] as? Int, session > 0,
              placement["top"] == nil || placement["top"] is NSNumber else {
            reject("invalid_file_access", "Invalid video placement.", nil)
            return
        }
        let top = (placement["top"] as? NSNumber)?.doubleValue
        Task { @MainActor in
            do {
                if top == nil && Self.cachedFiles[id] == nil { resolve(nil); return }
                let file = try Self.cachedFile(id, tabId: tabId, reloadKey: revision, windowId: windowId)
                if let top {
                    try await Self.mountVideo(id, file: file, session: session, top: top)
                } else {
                    Self.cachedFiles[id]?.video = file.video?.closing(session: session)
                }
                resolve(nil)
            } catch {
                reject("file_access_failed", error.localizedDescription, error as NSError)
            }
        }
    }

    @MainActor
    private static func mountVideo(_ id: UUID, file: CachedFile, session: Int, top: Double) async throws {
        guard GuestVideo.supports(file.name), top.isFinite, (52...16384).contains(top),
              let tab = UUID(uuidString: file.tabId),
              let model = BrowserViewModel.instance(windowId: file.windowId.flatMap { UUID(uuidString: $0) },
                                                    containingTabId: tab, reloadNonce: file.reloadKey),
              model.currentTabId == tab else { throw GuestFileImportFailure.unavailable }
        file.video?.finish()
        let video = GuestVideoPreview(session: session)
        cachedFiles[id]?.video = video
        do {
            let url = try await prepareDocument(id, tabId: file.tabId, reloadKey: file.reloadKey, windowId: file.windowId).value
            guard cachedFiles[id]?.video === video else { throw GuestFileImportFailure.unavailable }
            let player = try await GuestVideo.player(for: url)
            guard cachedFiles[id]?.video === video, model.currentTabId == tab,
                  let root = ActriumReactNativeHost.shared.cachedViewForTab(tabId: tab, windowId: model.windowId),
                  let window = root.window, let parent = window.rootViewController else {
                throw GuestFileImportFailure.unavailable
            }
            video.attach(player: player, root: root, parent: parent, top: top, model: model, tab: tab)
        } catch {
            if cachedFiles[id]?.video === video { cachedFiles[id]?.video = nil }
            throw error
        }
    }

    /// Serves the shared `host:file-import.read` / `.thumbnail` contract.
    ///
    /// macOS routes this through its renderer process, which owns referenced
    /// file handles. iOS keeps picked bytes in `cachedFiles`, so the UUID alone
    /// identifies the snapshot; `tabId`/`windowId`/`reloadKey` still scope it to
    /// the live Guest. `image` and `thumbnail` return nil for non-raster data,
    /// matching the macOS reply.
    @objc(accessFile:reloadKey:operation:fileId:offset:resolver:rejecter:)
    func accessFile(
        _ tabId: String, reloadKey: NSNumber, operation: String, fileId: String, offset: NSNumber,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        accessFile(
            tabId, reloadKey: reloadKey, windowId: nil, operation: operation, fileId: fileId,
            offset: offset, resolve: resolve, reject: reject
        )
    }

    @objc(accessFileInWindow:reloadKey:windowId:operation:fileId:offset:resolver:rejecter:)
    func accessFileInWindow(
        _ tabId: String, reloadKey: NSNumber, windowId: String, operation: String, fileId: String,
        offset: NSNumber, resolver resolve: @escaping RCTPromiseResolveBlock,
        rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        accessFile(
            tabId, reloadKey: reloadKey, windowId: windowId, operation: operation, fileId: fileId,
            offset: offset, resolve: resolve, reject: reject
        )
    }

    private func accessFile(
        _ tabId: String, reloadKey: NSNumber, windowId: String?, operation: String, fileId: String,
        offset: NSNumber, resolve: @escaping RCTPromiseResolveBlock,
        reject: @escaping RCTPromiseRejectBlock
    ) {
        guard !tabId.isEmpty, reloadKey.intValue >= 0,
              let id = UUID(uuidString: fileId),
              let action = GuestFileAccess.Operation(rawValue: operation),
              offset.int64Value >= 0 else {
            reject("invalid_file_access", "Invalid selected file request.", nil)
            return
        }
        let revision = reloadKey.intValue
        let start = offset.intValue
        DispatchQueue.main.async {
            switch action {
            case .release:
                do {
                    try Self.releaseAccess(
                        id, tabId: tabId, reloadKey: revision, windowId: windowId
                    )
                    resolve(nil)
                } catch {
                    reject("file_access_failed", error.localizedDescription, error as NSError)
                }
            case .pdfPage:
                Self.renderPDF(id, tabId: tabId, reloadKey: revision, windowId: windowId, index: start,
                               resolve: resolve, reject: reject)
            case .preview, .external:
                Task { @MainActor in
                    await Self.previewDocument(id, tabId: tabId, reloadKey: revision, windowId: windowId,
                                               external: action == .external,
                                               resolve: resolve, reject: reject)
                }
            case .read, .image, .thumbnail:
                let file: CachedFile
                do {
                    file = try Self.cachedFile(
                        id, tabId: tabId, reloadKey: revision, windowId: windowId
                    )
                } catch {
                    reject("file_access_failed", error.localizedDescription, error as NSError)
                    return
                }
                if action == .read {
                    do {
                        resolve(
                            try GuestFileAccess.read(file.data, offset: start)
                                .base64EncodedString()
                        )
                    } catch {
                        reject("file_access_failed", error.localizedDescription, error as NSError)
                    }
                    return
                }
                // A thumbnail that is already cached needs no ImageIO work, so
                // serve it without reserving a render slot; otherwise a burst of
                // requests for generated thumbnails could be rejected as busy.
                if action == .thumbnail, let thumbnail = file.thumbnail {
                    resolve(thumbnail.base64EncodedString())
                    return
                }
                // Decoding and resizing a preview can take long enough to stall
                // input, so snapshot the bytes on the main actor and render them
                // off the main thread.
                guard Self.rendersInFlight < Self.maxRendersInFlight else {
                    reject(
                        "file_access_failed",
                        GuestFileImportFailure.previewsBusy.localizedDescription, nil
                    )
                    return
                }
                Self.rendersInFlight += 1
                let snapshot = file.data
                let isThumbnail = action == .thumbnail
                Self.renderQueue.async {
                    let rendered = GuestFileAccess.image(snapshot, thumbnail: isThumbnail)
                    DispatchQueue.main.async {
                        Self.rendersInFlight -= 1
                        // The attachment may have been released or replaced while
                        // the render ran, so only resolve a still-owned snapshot.
                        guard (try? Self.cachedFile(
                            id, tabId: tabId, reloadKey: revision, windowId: windowId
                        )) != nil else {
                            reject(
                                "file_access_failed",
                                GuestFileImportFailure.unavailable.localizedDescription, nil
                            )
                            return
                        }
                        resolve(rendered?.base64EncodedString())
                    }
                }
            }
        }
    }

    @objc(cachedAttachment:reloadKey:action:fileId:resolver:rejecter:)
    func cachedAttachment(
        _ tabId: String, reloadKey: NSNumber, action: String, fileId: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        cachedAttachment(tabId, reloadKey: reloadKey, windowId: nil, action: action, fileId: fileId,
                         resolve: resolve, reject: reject)
    }

    @objc(cachedAttachmentInWindow:reloadKey:windowId:action:fileId:resolver:rejecter:)
    func cachedAttachmentInWindow(
        _ tabId: String, reloadKey: NSNumber, windowId: String, action: String, fileId: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        cachedAttachment(tabId, reloadKey: reloadKey, windowId: windowId, action: action, fileId: fileId,
                         resolve: resolve, reject: reject)
    }

    private func cachedAttachment(
        _ tabId: String, reloadKey: NSNumber, windowId: String?, action: String, fileId: String,
        resolve: @escaping RCTPromiseResolveBlock, reject: @escaping RCTPromiseRejectBlock
    ) {
        guard let id = UUID(uuidString: fileId) else {
            reject("invalid_cached_attachment", "Invalid attachment request.", nil)
            return
        }
        DispatchQueue.main.async {
            do {
                switch action {
                case "read":
                    let file = try Self.cachedFile(
                        id, tabId: tabId, reloadKey: reloadKey.intValue, windowId: windowId
                    )
                    resolve(["filename": file.name, "base64": file.data.base64EncodedString()])
                case "preview":
                    let url = try Self.previewURL(
                        id, tabId: tabId, reloadKey: reloadKey.intValue, windowId: windowId
                    )
                    resolve(url.absoluteString)
                case "release":
                    try Self.release(
                        id, tabId: tabId, reloadKey: reloadKey.intValue, windowId: windowId
                    )
                    resolve(nil)
                default:
                    reject("invalid_cached_attachment", "Invalid attachment request.", nil)
                }
            } catch {
                reject("cached_attachment_failed", error.localizedDescription, error as NSError)
            }
        }
    }

    @MainActor
    private static func owningWindow(
        tabId: String, windowId: String?, reloadKey: Int, requireActive: Bool = false
    ) -> UIWindow? {
        let parsedWindowId: UUID?
        if let windowId {
            guard let id = UUID(uuidString: windowId) else {
                importLogger.debug("[GuestFileImport] owningWindow: invalid windowId=\(windowId)")
                return nil
            }
            parsedWindowId = id
        } else {
            parsedWindowId = nil
        }
        guard let id = UUID(uuidString: tabId) else {
            importLogger.debug("[GuestFileImport] owningWindow: invalid tabId=\(tabId)")
            return nil
        }
        guard let viewModel = BrowserViewModel.instance(
            windowId: parsedWindowId,
            containingTabId: id,
            reloadNonce: reloadKey
        ) else {
            importLogger.debug(
                "[GuestFileImport] owningWindow: no viewModel tab=\(tabId) "
                    + "window=\(windowId ?? "nil") reload=\(reloadKey)"
            )
            return nil
        }
        guard !requireActive || viewModel.currentTabId == id else {
            importLogger.debug(
                "[GuestFileImport] owningWindow: tab is not active tab=\(tabId) "
                    + "current=\(String(describing: viewModel.currentTabId))"
            )
            return nil
        }
        guard let window = ActriumReactNativeHost.shared.cachedViewForTab(
            tabId: id, windowId: viewModel.windowId
        )?.window else {
            importLogger.debug(
                "[GuestFileImport] owningWindow: tab view has no window tab=\(tabId) "
                    + "window=\(viewModel.windowId)"
            )
            return nil
        }
        return window
    }

    @MainActor
    static func discardCachedFiles(forTab tabId: UUID, windowId: UUID? = nil) {
        let tabKey = tabId.uuidString
        let windowKey = windowId?.uuidString
        let ids = cachedFiles.compactMap { id, file in
            file.tabId == tabKey && file.windowId == windowKey ? id : nil
        }
        ids.forEach(discard)
    }

    /// Drops every cached attachment owned by one window when that window
    /// closes. Windowless attachments are not owned by any window.
    @MainActor
    static func discardCachedFiles(forWindow windowId: UUID) {
        let windowKey = windowId.uuidString
        let ids = cachedFiles.compactMap { id, file in
            file.windowId == windowKey ? id : nil
        }
        ids.forEach(discard)
    }

    @MainActor
    static func registerStored(_ url: URL, data: Data, tabId: String, reloadKey: Int, windowId: String?) throws -> String {
        guard cachedFiles.count < 64 else { throw GuestFileImportFailure.cacheFull }
        let id = UUID()
        cachedFiles[id] = CachedFile(tabId: tabId, windowId: windowId, reloadKey: reloadKey,
            name: url.lastPathComponent, data: data, thumbnail: nil, canPreview: true, storedURL: url, previewURL: nil)
        return id.uuidString
    }

    @MainActor
    static func storedURL(_ id: UUID, tabId: String, reloadKey: Int, windowId: String?) -> URL? {
        guard let file = cachedFiles[id], file.tabId == tabId, file.reloadKey == reloadKey,
              file.windowId == windowId else { return nil }
        return file.storedURL
    }

    @MainActor
    static func cache(
        _ files: [GuestImportedFile], tabId: String, reloadKey: Int, windowId: String?
    ) throws -> [[String: Any]] {
        let stale = cachedFiles.compactMap { id, file in
            file.tabId == tabId && file.windowId == windowId && file.reloadKey != reloadKey ? id : nil
        }
        stale.forEach(discard)
        let used = cachedFiles.values.reduce(0) { $0 + ($1.storedURL == nil ? $1.data.count : 0) }
        let added = files.reduce(0) { $0 + $1.data.count }
        guard files.count <= 64 - cachedFiles.count,
              added <= guestFileImportMaxReferenceBytes - used else {
            throw GuestFileImportFailure.cacheFull
        }

        return files.map { file in
            let id = UUID()
            cachedFiles[id] = CachedFile(
                tabId: tabId, windowId: windowId, reloadKey: reloadKey, name: file.name,
                data: file.data, thumbnail: file.thumbnail, canPreview: file.canPreview,
                previewURL: nil
            )
            return withThumbnail([
                "fileId": id.uuidString,
                "name": file.name,
                "size": file.data.count,
                "canPreview": file.canPreview,
            ], file.thumbnail)
        }
    }

    /// Service uploads have no window ID: the JS `upload(tabId, request)` bridge
    /// only carries the tab. A `fileId` is a freshly minted UUID that never
    /// crosses windows, so matching tab and reload key is sufficient and a
    /// window-scoped lookup would wrongly reject uploads from restored tabs.
    @MainActor
    static func uploadSnapshot(fileId: UUID, tabId: String, reloadKey: Int) throws -> GuestUploadSnapshot {
        guard let file = cachedFiles[fileId],
              file.tabId == tabId,
              file.reloadKey == reloadKey else {
            importLogger.error(
                "[GuestFileImport] upload snapshot unavailable fileId=\(fileId) tab=\(tabId) reloadKey=\(reloadKey)"
            )
            throw GuestFileImportFailure.unavailable
        }
        importLogger.notice(
            "[GuestFileImport] upload snapshot fileId=\(fileId) tab=\(tabId) reloadKey=\(reloadKey) size=\(file.data.count)"
        )
        return GuestUploadSnapshot(fileId: fileId, size: file.data.count, data: file.data)
    }

    @MainActor
    static func exportSource(
        _ id: UUID, tabId: String, reloadKey: Int, windowId: String?
    ) throws -> (String, Data) {
        let file = try cachedFile(id, tabId: tabId, reloadKey: reloadKey, windowId: windowId)
        return (file.name, file.data)
    }

    @MainActor
    private static func cachedFile(
        _ id: UUID, tabId: String, reloadKey: Int, windowId: String?
    ) throws -> CachedFile {
        guard let file = cachedFiles[id],
              file.tabId == tabId,
              file.windowId == windowId,
              file.reloadKey == reloadKey else {
            throw GuestFileImportFailure.unavailable
        }
        return file
    }

    @MainActor
    private static func releaseAccess(
        _ id: UUID, tabId: String, reloadKey: Int, windowId: String?
    ) throws {
        // Releasing an already released attachment stays idempotent.
        guard cachedFiles[id] != nil else { return }
        _ = try cachedFile(id, tabId: tabId, reloadKey: reloadKey, windowId: windowId)
        discard(id)
    }

    private static let officeExtensions: Set<String> = ["doc", "docx", "xls", "xlsx", "ppt", "pptx"]
    private static let externalExtensions: Set<String> = [
        "pdf", "txt", "md", "markdown", "json", "csv", "tsv", "rtf",
        "odt", "ods", "odp", "pages", "numbers", "key", "epub",
        "mp3", "m4a", "aac", "wav", "flac", "ogg", "opus", "aif",
        "aiff", "zip", "7z", "rar", "tar", "gz", "tgz", "bz2",
        "xz",
    ]

    @MainActor
    private static func renderPDF(
        _ id: UUID, tabId: String, reloadKey: Int, windowId: String?, index: Int,
        resolve: @escaping RCTPromiseResolveBlock, reject: @escaping RCTPromiseRejectBlock
    ) {
        do {
            let file = try cachedFile(id, tabId: tabId, reloadKey: reloadKey, windowId: windowId)
            guard (file.name as NSString).pathExtension.lowercased() == "pdf" else {
                throw GuestFileImportFailure.unsupportedPreview
            }
            guard rendersInFlight < maxRendersInFlight else { throw GuestFileImportFailure.previewsBusy }
            rendersInFlight += 1
            let data = file.data
            renderQueue.async {
                let result = Result { try GuestPDFPage(document: PDFDocument(data: data), index: index) }
                DispatchQueue.main.async {
                    rendersInFlight -= 1
                    do {
                        _ = try cachedFile(id, tabId: tabId, reloadKey: reloadKey, windowId: windowId)
                        let page = try result.get()
                        resolve(["count": page.count, "width": page.width, "height": page.height,
                                 "base64": page.jpeg.base64EncodedString()])
                    } catch {
                        reject("file_access_failed", error.localizedDescription, error as NSError)
                    }
                }
            }
        } catch {
            reject("file_access_failed", error.localizedDescription, error as NSError)
        }
    }

    @MainActor
    private static func previewDocument(
        _ id: UUID, tabId: String, reloadKey: Int, windowId: String?, external: Bool,
        resolve: @escaping RCTPromiseResolveBlock, reject: @escaping RCTPromiseRejectBlock
    ) async {
        do {
            let file = try cachedFile(id, tabId: tabId, reloadKey: reloadKey, windowId: windowId)
            let ext = (file.name as NSString).pathExtension.lowercased()
            guard officeExtensions.contains(ext) || GuestVideo.supports(file.name) || externalExtensions.contains(ext) else {
                throw GuestFileImportFailure.unsupportedPreview
            }
            if !external, ["txt", "md", "markdown", "json"].contains(ext) {
                let text: Any = file.data.count <= 64 * 1024 ? String(decoding: file.data, as: UTF8.self) as Any : NSNull()
                resolve(["name": file.name, "text": text])
                return
            }
            let url = try await prepareDocument(id, tabId: tabId, reloadKey: reloadKey, windowId: windowId).value
            guard cachedFiles[id] != nil, let window = owningWindow(tabId: tabId, windowId: windowId, reloadKey: reloadKey, requireActive: true),
                  let presenter = presenter(in: window), !(presenter is QLPreviewController),
                  !presenter.isBeingDismissed else { throw GuestFileImportFailure.unavailable }
            let item = url as NSURL
            if !external, officeExtensions.contains(ext),
               QLPreviewController.canPreview(item) {
                let source = GuestOfficePreview(item: item)
                cachedFiles[id]?.officeSource = source
                source.present(in: presenter)
            } else {
                let interaction = UIDocumentInteractionController(url: url)
                interaction.name = file.name
                let bounds = presenter.view.bounds
                let anchor = CGRect(x: bounds.midX, y: bounds.midY, width: 1, height: 1)
                guard interaction.presentOpenInMenu(from: anchor, in: presenter.view, animated: true) else {
                    reject("file_access_failed", "No application can open this document.", nil)
                    return
                }
                cachedFiles[id]?.interaction = interaction
            }
            resolve(nil)
        } catch {
            reject("file_access_failed", error.localizedDescription, error as NSError)
        }
    }

    @MainActor
    static func prepareDocument(
        _ id: UUID, tabId: String, reloadKey: Int, windowId: String?
    ) throws -> Task<URL, Error> {
        let file = try cachedFile(id, tabId: tabId, reloadKey: reloadKey, windowId: windowId)
        if let url = file.storedURL ?? file.previewURL { return Task { url } }
        if let pending = file.preparation { return pending }

        // The file owns the write. A new placement may replace the player while the write is pending.
        let task = Task { @MainActor [name = file.name, data = file.data] in
            defer { cachedFiles[id]?.preparation = nil }
            let url = try await Task.detached(priority: .userInitiated) {
                try writePreview(id, name: name, data: data)
            }.value
            guard cachedFiles[id] != nil else {
                try FileManager.default.removeItem(at: url)
                throw GuestFileImportFailure.unavailable
            }
            cachedFiles[id]?.previewURL = url
            return url
        }
        cachedFiles[id]?.preparation = task
        return task
    }

    @MainActor
    private static func previewURL(
        _ id: UUID, tabId: String, reloadKey: Int, windowId: String?
    ) throws -> URL {
        let file = try cachedFile(id, tabId: tabId, reloadKey: reloadKey, windowId: windowId)
        guard file.canPreview else { throw GuestFileImportFailure.notAnImage }
        if let url = file.storedURL ?? file.previewURL { return url }

        let url = try writePreview(id, name: file.name, data: file.data)
        cachedFiles[id]?.previewURL = url
        return url
    }

    nonisolated private static func writePreview(_ id: UUID, name: String, data: Data) throws -> URL {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("ActriumGuestFileImport", isDirectory: true)
        try FileManager.default.createDirectory(
            at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700]
        )
        let pathExtension = (name as NSString).pathExtension
        let safeExtension = pathExtension.range(of: "^[a-zA-Z0-9]{1,12}$", options: .regularExpression) != nil
            ? ".\(pathExtension)" : ""
        let url = directory.appendingPathComponent(id.uuidString + safeExtension)
        try data.write(to: url, options: .atomic)
        return url
    }

    @MainActor
    private static func release(_ id: UUID, tabId: String, reloadKey: Int, windowId: String?) throws {
        guard reloadKey >= 0 else { throw GuestFileImportFailure.unavailable }
        if let file = cachedFiles[id] {
            guard file.tabId == tabId, file.windowId == windowId, file.reloadKey == reloadKey else {
                throw GuestFileImportFailure.unavailable
            }
            discard(id)
        }
    }

    @MainActor
    private static func discard(_ id: UUID) {
        guard let file = cachedFiles.removeValue(forKey: id) else { return }
        file.video?.finish()
        file.interaction?.dismissMenu(animated: false)
        guard let url = file.previewURL else { return }
        if let source = file.officeSource {
            source.dismiss { removePreview(url) }
        } else {
            removePreview(url)
        }
    }

    @MainActor
    private static func removePreview(_ url: URL) {
        do {
            try FileManager.default.removeItem(at: url)
        } catch {
            AppLogger.reactNative.error("Could not remove attachment preview: \(error.localizedDescription)")
        }
    }

    /// Shapes cached-attachment metadata as the reference reply consumed by
    /// `pickReferenced`: `fileId`, `name`, `size`, and a non-optional MIME
    /// `type` (empty when the extension has no known type, matching macOS).
    static func referenceItem(_ item: [String: Any]) -> [String: Any] {
        var output: [String: Any] = [:]
        if let fileId = item["fileId"] { output["fileId"] = fileId }
        if let name = item["name"] {
            output["name"] = name
            if let name = name as? String {
                output["type"] =
                    UTType(filenameExtension: (name as NSString).pathExtension)?.preferredMIMEType ?? ""
            }
        }
        if let size = item["size"] { output["size"] = size }
        return output
    }

    private static func withThumbnail(_ item: [String: Any], _ thumbnail: Data?) -> [String: Any] {
        var output = item
        if let thumbnail { output["thumbnailBase64"] = thumbnail.base64EncodedString() }
        return output
    }

    private static func contentType(for filter: String) throws -> UTType {
        switch filter {
        case "*/*": return .data
        case "image/*": return .image
        case "audio/*": return .audio
        case "video/*": return .movie
        default:
            let type = filter.hasPrefix(".")
                ? UTType(filenameExtension: String(filter.dropFirst()))
                : UTType(mimeType: filter)
            guard let type else { throw GuestFileImportFailure.unsupportedFilter }
            return type
        }
    }

    @MainActor
    private static func presenter(in window: UIWindow) -> UIViewController? {
        var controller = window.rootViewController
        while let presented = controller?.presentedViewController {
            controller = presented
        }
        return controller
    }

    @objc static func requiresMainQueueSetup() -> Bool { false }
}

private enum GuestFileImportSource: String {
    case files
    case photos
}

private final class GuestFileImportPicker: NSObject {
    typealias Source = GuestFileImportSource

    private let source: Source
    private let contentTypes: [UTType]
    private let multiple: Bool
    private let maxBytes: Int
    private weak var presenter: UIViewController?
    private var completion: ((Result<[GuestImportedFile], Error>) -> Void)?

    init(
        source: Source, contentTypes: [UTType], multiple: Bool, presenter: UIViewController,
        maxBytes: Int,
        completion: @escaping (Result<[GuestImportedFile], Error>) -> Void
    ) {
        self.source = source
        self.contentTypes = contentTypes
        self.multiple = multiple
        self.maxBytes = maxBytes
        self.presenter = presenter
        self.completion = completion
    }

    func present() {
        importLogger.notice(
            "[GuestFileImport] present source=\(self.source.rawValue) presenterNil=\(self.presenter == nil)"
        )
        switch source {
        case .files:
            let picker = UIDocumentPickerViewController(
                forOpeningContentTypes: contentTypes.isEmpty ? [.data] : contentTypes, asCopy: true
            )
            picker.allowsMultipleSelection = multiple
            picker.delegate = self
            presenter?.present(picker, animated: true)
        case .photos:
            var configuration = PHPickerConfiguration()
            configuration.filter = .images
            configuration.preferredAssetRepresentationMode = .current
            configuration.selectionLimit = multiple ? guestFileImportMaxCount : 1
            if multiple { configuration.selection = .ordered }
            let picker = PHPickerViewController(configuration: configuration)
            picker.delegate = self
            presenter?.present(picker, animated: true)
        }
        // If the presenter is nil or already presenting another controller,
        // UIKit silently drops the presentation and never calls the delegate.
        importLogger.notice(
            "[GuestFileImport] present returned source=\(self.source.rawValue) "
                + "presenterNil=\(self.presenter == nil)"
        )
    }

    /// File-read failures for a picked URL surface as `NSError`s whose
    /// `userInfo` and description embed the document path. Map anything that is
    /// not one of our own failures to a generic category before it reaches the
    /// release log or the JS rejection.
    private static func sanitizedFailure(_ error: Error) -> GuestFileImportFailure {
        (error as? GuestFileImportFailure) ?? .unreadableItem
    }

    /// A path-free failure label for logging: our own case name, or the error
    /// domain and numeric code for anything else.
    private static func errorCategory(_ error: Error) -> String {
        if let failure = error as? GuestFileImportFailure { return String(describing: failure) }
        let nsError = error as NSError
        return "\(nsError.domain) #\(nsError.code)"
    }

    private func finish(_ result: Result<[GuestImportedFile], Error>) {
        let complete = completion
        completion = nil
        switch result {
        case .success(let files):
            importLogger.notice("[GuestFileImport] finish success count=\(files.count)")
        case .failure(let error):
            // Only the failure category leaves the picker: a raw Cocoa/PhotoKit
            // error carries the selected URL in its userInfo and description.
            importLogger.error("[GuestFileImport] finish failure category=\(Self.errorCategory(error))")
        }
        DispatchQueue.main.async {
            complete?(result)
        }
    }

    private func read(_ urls: [URL]) {
        guard urls.count <= guestFileImportMaxCount else {
            importLogger.error("[GuestFileImport] read rejected: too many files count=\(urls.count)")
            finish(.failure(GuestFileImportFailure.tooManyFiles))
            return
        }
        importLogger.notice("[GuestFileImport] reading files count=\(urls.count) maxBytes=\(self.maxBytes)")
        DispatchQueue.global(qos: .userInitiated).async {
            do {
                var remaining = self.maxBytes
                let files = try urls.map { url -> GuestImportedFile in
                    let file = try Self.readFile(url, limit: remaining)
                    remaining -= file.data.count
                    return file
                }
                self.finish(.success(files))
            } catch {
                self.finish(.failure(Self.sanitizedFailure(error)))
            }
        }
    }

    private func readPhotos(_ results: [PHPickerResult]) {
        guard results.count <= guestFileImportMaxCount else {
            importLogger.error("[GuestFileImport] readPhotos rejected: too many photos count=\(results.count)")
            finish(.failure(GuestFileImportFailure.tooManyFiles))
            return
        }
        importLogger.notice("[GuestFileImport] reading photos count=\(results.count) maxBytes=\(self.maxBytes)")
        readPhoto(results, at: 0, remaining: maxBytes, files: [])
    }

    private func readPhoto(
        _ results: [PHPickerResult], at index: Int, remaining: Int, files: [GuestImportedFile]
    ) {
        guard index < results.count else {
            finish(.success(files))
            return
        }
        let provider = results[index].itemProvider
        guard let type = provider.registeredTypeIdentifiers.first(where: {
            UTType($0)?.conforms(to: .image) == true
        }) else {
            importLogger.error(
                "[GuestFileImport] readPhoto rejected: no image type index=\(index) "
                    + "types=\(provider.registeredTypeIdentifiers)"
            )
            finish(.failure(GuestFileImportFailure.unreadableItem))
            return
        }
        provider.loadFileRepresentation(forTypeIdentifier: type) { url, error in
            do {
                if let error { throw error }
                guard let url else { throw GuestFileImportFailure.unreadableItem }
                let file = try Self.readFile(url, limit: remaining)
                self.readPhoto(
                    results, at: index + 1, remaining: remaining - file.data.count, files: files + [file]
                )
            } catch {
                importLogger.error(
                    "[GuestFileImport] readPhoto failed index=\(index) category=\(Self.errorCategory(error))"
                )
                self.finish(.failure(Self.sanitizedFailure(error)))
            }
        }
    }

    private static func readFile(_ url: URL, limit: Int) throws -> GuestImportedFile {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let values = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
        importLogger.debug(
            "[GuestFileImport] readFile scoped=\(scoped) "
                + "isRegular=\(String(describing: values.isRegularFile)) "
                + "size=\(String(describing: values.fileSize)) limit=\(limit)"
        )
        guard values.isRegularFile == true, let size = values.fileSize, size <= limit else {
            importLogger.error(
                "[GuestFileImport] readFile rejected "
                    + "isRegular=\(String(describing: values.isRegularFile)) "
                    + "size=\(String(describing: values.fileSize)) limit=\(limit)"
            )
            throw GuestFileImportFailure.tooLarge(limit)
        }
        let data = try Data(contentsOf: url)
        guard data.count <= limit else {
            importLogger.error(
                "[GuestFileImport] readFile actual size exceeds limit count=\(data.count) limit=\(limit)"
            )
            throw GuestFileImportFailure.tooLarge(limit)
        }
        let image = Self.inspectImage(data: data, fileExtension: url.pathExtension)
        importLogger.debug(
            "[GuestFileImport] readFile ok bytes=\(data.count) "
                + "canPreview=\(image.canPreview) hasThumbnail=\(image.thumbnail != nil)"
        )
        return GuestImportedFile(
            name: url.lastPathComponent, data: data,
            thumbnail: image.thumbnail, canPreview: image.canPreview
        )
    }

    private static func inspectImage(data: Data, fileExtension: String) -> (canPreview: Bool, thumbnail: Data?) {
        guard let source = CGImageSourceCreateWithData(
            data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary
        ) else { return (false, nil) }
        let options: [CFString: Any] = [
            kCGImageSourceThumbnailMaxPixelSize: 128,
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
        ]
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else {
            return (true, nil)
        }
        let output = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            output, UTType.jpeg.identifier as CFString, 1, nil
        ) else { return (true, nil) }
        CGImageDestinationAddImage(destination, image, [kCGImageDestinationLossyCompressionQuality: 0.7] as CFDictionary)
        guard CGImageDestinationFinalize(destination), output.length <= guestFileImportMaxThumbnailBytes else {
            return (true, nil)
        }
        return (true, output as Data)
    }
}

extension GuestFileImportPicker: UIDocumentPickerDelegate {
    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        importLogger.notice("[GuestFileImport] documentPicker didPick count=\(urls.count)")
        read(urls)
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        importLogger.notice("[GuestFileImport] documentPicker cancelled")
        finish(.success([]))
    }
}

extension GuestFileImportPicker: PHPickerViewControllerDelegate {
    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        importLogger.notice("[GuestFileImport] photo picker didFinish count=\(results.count)")
        picker.dismiss(animated: true)
        readPhotos(results)
    }
}

@MainActor
private final class GuestOfficePreview: NSObject, QLPreviewControllerDataSource {
    let item: NSURL

    private weak var controller: QLPreviewController?

    init(item: NSURL) { self.item = item }

    func present(in presenter: UIViewController) {
        let preview = QLPreviewController()
        preview.dataSource = self
        controller = preview
        presenter.present(preview, animated: true)
    }

    func dismiss(completion: @escaping () -> Void) {
        guard let controller, controller.presentingViewController != nil else {
            completion()
            return
        }
        // A release may arrive during presentation or interactive dismissal.
        if let transition = controller.transitionCoordinator,
           transition.animate(alongsideTransition: nil, completion: { [self] _ in
               close(controller, completion: completion)
           }) { return }
        close(controller, completion: completion)
    }

    private func close(_ preview: QLPreviewController, completion: @escaping () -> Void) {
        guard preview.presentingViewController != nil else {
            completion()
            return
        }
        // Quick Look holds its data source weakly. Keep it alive until dismissal finishes.
        preview.dismiss(animated: false) { [self] in
            withExtendedLifetime(self) { completion() }
        }
    }

    func numberOfPreviewItems(in controller: QLPreviewController) -> Int { 1 }

    func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> QLPreviewItem {
        item
    }
}
