import Combine
import Foundation
import React
import UIKit

private enum GuestFileExportFailure: LocalizedError {
    case unavailable
    case timedOut

    var errorDescription: String? {
        switch self {
        case .unavailable: "File export is unavailable for this tab or file."
        case .timedOut: "The save dialog was closed or timed out."
        }
    }
}

@objc(GuestFileExport)
final class GuestFileExportModule: NSObject {
    private static var activeExporter: GuestFileExportPicker?

    @objc(save:reloadKey:request:resolver:rejecter:)
    func save(
        _ tabId: String, reloadKey: NSNumber, request: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        performSave(
            tabId: tabId, windowId: nil, reloadKey: reloadKey, request: request,
            resolve: resolve, reject: reject
        )
    }

    @objc(saveInWindow:reloadKey:windowId:request:resolver:rejecter:)
    func saveInWindow(
        _ tabId: String, reloadKey: NSNumber, windowId: String, request: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        performSave(
            tabId: tabId, windowId: windowId, reloadKey: reloadKey, request: request,
            resolve: resolve, reject: reject
        )
    }

    private func performSave(
        tabId: String, windowId: String?, reloadKey: NSNumber, request: String,
        resolve: @escaping RCTPromiseResolveBlock, reject: @escaping RCTPromiseRejectBlock
    ) {
        let call: GuestFileExportCall
        do {
            call = try GuestFileExportCall(reloadKey: reloadKey.intValue, request: request)
        } catch {
            reject("invalid_file_export", "Invalid export request.", error)
            return
        }

        DispatchQueue.main.async {
            let stored = call.fileId.flatMap {
                GuestFileImportModule.storedURL($0, tabId: tabId, reloadKey: call.reloadKey, windowId: windowId)
            }
            guard let session = Self.owningSession(
                tabId: tabId, windowId: windowId, reloadKey: call.reloadKey, reference: call.action == "reference" && stored == nil
            ) else {
                reject("file_export_failed", GuestFileExportFailure.unavailable.localizedDescription, nil)
                return
            }
            let key = Owner(window: session.windowId, tab: tabId)
            if call.action == "abort" || Self.activeExporter != nil {
                if Self.transfers[key]?.spool.matches(call) == true { Self.transfers[key] = nil }
                if call.action == "abort" { resolve(["saved": false]) }
                else { reject("file_export_failed", "A file dialog is already open.", nil) }
                return
            }
            guard let presenter = Self.presenter(in: session.window) else {
                reject("file_export_failed", GuestFileExportFailure.unavailable.localizedDescription, nil)
                return
            }
            let staged: (directory: URL?, fileURL: URL)
            do {
                if let stored, call.action == "reference" {
                    staged = (nil, stored)
                } else {
                    guard let source = try Self.prepare(call, session, tabId, windowId) else {
                        resolve(["saved": false])
                        return
                    }
                    staged = try Self.stage(source)
                }
            } catch {
                let message = (error as? GuestExportSpool.Failure)?.localizedDescription ?? "Could not stage the file for export."
                reject("file_export_failed", message, error as NSError)
                return
            }
            let picker = GuestFileExportPicker(
                windowId: session.windowId,
                fileURL: staged.fileURL,
                stagingDirectory: staged.directory,
                owningTab: session.ownsTab,
                invalidation: session.invalidation,
                presenter: presenter
            ) { result in
                Self.activeExporter = nil
                switch result {
                case .failure(let error):
                    reject("file_export_failed", error.localizedDescription, error as NSError)
                case .success(let saved):
                    resolve(["saved": saved])
                }
            }
            Self.activeExporter = picker
            picker.present()
        }
    }

    /// Window teardown (`BrowserViewModel.deinit`) removes the window's runtime
    /// views without changing `tabs`, so the picker's tab subscription never
    /// fires. Cancel the export before the window's resources are released so a
    /// later export can start immediately instead of waiting for the timeout.
    @MainActor
    static func discardPending(forWindow windowId: UUID) {
        transfers = transfers.filter { $0.key.window != windowId }
        guard let exporter = activeExporter, exporter.windowId == windowId else { return }
        exporter.cancel()
    }

    private struct OwnedSession {
        let windowId: UUID
        let window: UIWindow
        let ownsTab: () -> Bool
        let invalidation: AnyPublisher<Void, Never>
    }

    @MainActor
    static func authorized(_ tabs: [Tab], _ id: UUID, _ window: UUID, _ reload: Int, _ reference: Bool) -> Bool {
        let grants = CapabilitySessionGrantStore.shared.snapshot(for: id, windowId: window).grants
        let tab = tabs.first { $0.id == id }
        let required = reference ? [GuestFileExportCall.capability, "host:file-import.pick"] : [GuestFileExportCall.capability]
        return required.allSatisfy { capability in
            grants[capability] == "granted" && BrowserViewModel.isCapabilityPermissionRequestValid(
                tab: tab, expectedReloadNonce: reload, capability: capability
            )
        }
    }

    @MainActor
    private static func owningSession(
        tabId: String, windowId: String?, reloadKey: Int, reference: Bool
    ) -> OwnedSession? {
        let parsedWindowId: UUID?
        if let windowId {
            guard let id = UUID(uuidString: windowId) else { return nil }
            parsedWindowId = id
        } else {
            parsedWindowId = nil
        }
        guard let id = UUID(uuidString: tabId),
              let viewModel = BrowserViewModel.instance(
                  windowId: parsedWindowId, containingTabId: id, reloadNonce: reloadKey
              ),
              Self.authorized(viewModel.tabs, id, viewModel.windowId, reloadKey, reference),
              let window = ActriumReactNativeHost.shared.cachedViewForTab(
                  tabId: id, windowId: viewModel.windowId
              )?.window
        else { return nil }
        let owningWindowId = viewModel.windowId
        // Capture the bridge that hosted this export. The watchdog keeps the
        // tab bound while destroying that instance, and SwiftUI may have
        // already cached a replacement root by the time a notification is
        // delivered, so only identity identifies our Guest session.
        let owningInstance = RuntimeInstancePool.shared.instance(hosting: id, windowId: owningWindowId)
        let ownsTab: () -> Bool = { @MainActor in
            guard let current = BrowserViewModel.instance(
                windowId: owningWindowId, containingTabId: id, reloadNonce: reloadKey
            ) else { return false }
            return Self.authorized(current.tabs, id, owningWindowId, reloadKey, reference)
        }
        // `BrowserViewModel.tabs` is the source of truth for a Guest session.
        // Closing, reloading (reloadNonce), or replacing the tab all publish a
        // new array, so the picker can dismiss as soon as the session is gone
        // instead of rejecting after UIKit has already copied the file.
        let tabInvalidation = viewModel.$tabs
            .filter { tabs in
                !Self.authorized(tabs, id, owningWindowId, reloadKey, reference)
            }
            .map { _ in () }
        // The runtime watchdog invalidates a bridge while keeping the tab array
        // untouched, so a picker could otherwise outlive the Guest that opened
        // it. Match the posted instance to the bridge that hosted this session:
        // a replacement root for the same tab may already be cached by the time
        // the main queue delivers the notification, so asking whether the tab
        // still has a cached view would drop the original bridge's signal.
        let runtimeInvalidation = NotificationCenter.default
            .publisher(for: .actriumRuntimeInstanceDidInvalidate)
            .receive(on: DispatchQueue.main)
            .filter { notification in
                guard let owningInstance else { return false }
                return notification.object as? RuntimeInstance === owningInstance
            }
            .map { _ in () }
        let invalidation = Publishers.Merge(tabInvalidation, runtimeInvalidation)
            .eraseToAnyPublisher()
        return OwnedSession(
            windowId: owningWindowId, window: window,
            ownsTab: ownsTab, invalidation: invalidation
        )
    }

    private struct Owner: Hashable {
        let window: UUID
        let tab: String
    }

    private struct Transfer {
        let spool: GuestExportSpool
        let invalidation: AnyCancellable
    }

    private enum Source {
        case reference(String, Data)
        case generated(String, GuestExportSpool)
    }

    @MainActor private static var transfers: [Owner: Transfer] = [:]

    @MainActor
    private static func prepare(
        _ call: GuestFileExportCall, _ session: OwnedSession, _ tab: String, _ window: String?
    ) throws -> Source? {
        if let id = call.fileId, call.action == "reference" {
            let (name, data) = try GuestFileImportModule.exportSource(
                id, tabId: tab, reloadKey: call.reloadKey, windowId: window
            )
            return .reference(name, data)
        }
        let key = Owner(window: session.windowId, tab: tab)
        let spool = try GuestExportSpool.forRequest(call, existing: transfers[key]?.spool)
        do {
            try spool.append(call)
        } catch {
            if transfers[key]?.spool.matches(call) == true { transfers[key] = nil }
            throw error
        }
        if call.action == "finish" {
            transfers[key] = nil
            return .generated(call.name, spool)
        }
        if transfers[key]?.spool !== spool {
            let invalidation = session.invalidation.receive(on: DispatchQueue.main).sink { [weak spool] _ in
                if transfers[key]?.spool === spool { transfers[key] = nil }
            }
            transfers[key] = Transfer(spool: spool, invalidation: invalidation)
        }
        return nil
    }

    private static func stage(_ source: Source) throws -> (directory: URL, fileURL: URL) {
        let name: String
        switch source {
        case .reference(let filename, _), .generated(let filename, _): name = filename
        }
        guard GuestFileExportCall.validName(name) else { throw GuestFileExportFailure.unavailable }
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("ActriumGuestFileExport", isDirectory: true)
        try FileManager.default.createDirectory(
            at: root, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700]
        )
        let directory = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(
            at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700]
        )
        let fileURL = directory.appendingPathComponent(name, isDirectory: false)
        do {
            switch source {
            case .reference(_, let data): try data.write(to: fileURL, options: .atomic)
            case .generated(_, let spool): try FileManager.default.linkItem(at: spool.url, to: fileURL)
            }
        } catch {
            do { try FileManager.default.removeItem(at: directory) }
            catch { NSLog("Could not remove export staging directory: %@", error.localizedDescription) }
            throw error
        }
        return (directory, fileURL)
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

@MainActor
private final class GuestFileExportPicker: NSObject {
    fileprivate let windowId: UUID
    private let fileURL: URL
    private let stagingDirectory: URL?
    private let owningTab: () -> Bool
    private let invalidation: AnyPublisher<Void, Never>
    private weak var presenter: UIViewController?
    private weak var documentPicker: UIDocumentPickerViewController?
    private var timeoutWorkItem: DispatchWorkItem?
    private var invalidationCancellable: AnyCancellable?
    private var completion: ((Result<Bool, Error>) -> Void)?

    init(
        windowId: UUID, fileURL: URL, stagingDirectory: URL?,
        owningTab: @escaping () -> Bool,
        invalidation: AnyPublisher<Void, Never>,
        presenter: UIViewController, completion: @escaping (Result<Bool, Error>) -> Void
    ) {
        self.windowId = windowId
        self.fileURL = fileURL
        self.stagingDirectory = stagingDirectory
        self.owningTab = owningTab
        self.invalidation = invalidation
        self.presenter = presenter
        self.completion = completion
    }

    func present() {
        let picker = UIDocumentPickerViewController(forExporting: [fileURL], asCopy: true)
        picker.delegate = self
        documentPicker = picker
        invalidationCancellable = invalidation.sink { [weak self] in
            self?.finish(.failure(GuestFileExportFailure.unavailable), dismiss: true)
        }
        let timeout = DispatchWorkItem { [weak self] in
            self?.finish(.failure(GuestFileExportFailure.timedOut), dismiss: true)
        }
        timeoutWorkItem = timeout
        DispatchQueue.main.asyncAfter(
            deadline: .now() + .seconds(GuestFileExportCall.dialogTimeoutSeconds), execute: timeout
        )
        presenter?.present(picker, animated: true)
    }

    /// Ends the export because its owning window or runtime bridge went away.
    fileprivate func cancel() {
        finish(.failure(GuestFileExportFailure.unavailable), dismiss: true)
    }

    private func finish(_ result: Result<Bool, Error>, dismiss: Bool = false) {
        // Clear completion before dismissing so a dismissal callback cannot
        // settle the same promise twice.
        let complete = completion
        completion = nil
        invalidationCancellable?.cancel()
        invalidationCancellable = nil
        timeoutWorkItem?.cancel()
        timeoutWorkItem = nil
        let picker = documentPicker
        documentPicker = nil
        if let stagingDirectory { try? FileManager.default.removeItem(at: stagingDirectory) }
        if dismiss {
            picker?.dismiss(animated: true)
        }
        complete?(result)
    }
}

extension GuestFileExportPicker: UIDocumentPickerDelegate {
    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        if owningTab() {
            finish(.success(true))
        } else {
            finish(.failure(GuestFileExportFailure.unavailable))
        }
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        finish(.success(false))
    }
}
