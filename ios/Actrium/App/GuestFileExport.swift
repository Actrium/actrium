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

    @objc(save:reloadKey:name:base64:resolver:rejecter:)
    func save(
        _ tabId: String, reloadKey: NSNumber, name: String, base64: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        performSave(
            tabId: tabId, windowId: nil, reloadKey: reloadKey, name: name, base64: base64,
            resolve: resolve, reject: reject
        )
    }

    @objc(saveInWindow:reloadKey:windowId:name:base64:resolver:rejecter:)
    func saveInWindow(
        _ tabId: String, reloadKey: NSNumber, windowId: String, name: String, base64: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        performSave(
            tabId: tabId, windowId: windowId, reloadKey: reloadKey, name: name, base64: base64,
            resolve: resolve, reject: reject
        )
    }

    private func performSave(
        tabId: String, windowId: String?, reloadKey: NSNumber, name: String, base64: String,
        resolve: @escaping RCTPromiseResolveBlock, reject: @escaping RCTPromiseRejectBlock
    ) {
        guard base64.utf8.count <= GuestFileExportCall.maxBase64Bytes, let data = Data(base64Encoded: base64) else {
            reject("invalid_file_export", "The file data is invalid or exceeds 7 MiB.", nil)
            return
        }
        let call = GuestFileExportCall(reloadKey: reloadKey.intValue, name: name, data: data)
        guard call.hasValidArguments else {
            reject("invalid_file_export", "The file name is invalid or the file exceeds 7 MiB.", nil)
            return
        }

        DispatchQueue.main.async {
            guard Self.activeExporter == nil else {
                reject("file_export_failed", "A file dialog is already open.", nil)
                return
            }
            guard let session = Self.owningSession(
                      tabId: tabId, windowId: windowId, reloadKey: call.reloadKey
                  ),
                  let presenter = Self.presenter(in: session.window) else {
                reject("file_export_failed", GuestFileExportFailure.unavailable.localizedDescription, nil)
                return
            }
            let staged: (directory: URL, fileURL: URL)
            do {
                staged = try Self.stage(call)
            } catch {
                reject("file_export_failed", "Could not stage the file for export.", error as NSError)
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
    private static func owningSession(
        tabId: String, windowId: String?, reloadKey: Int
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
              BrowserViewModel.isCapabilityPermissionRequestValid(
                  tab: viewModel.tabs.first(where: { $0.id == id }),
                  expectedReloadNonce: reloadKey,
                  capability: GuestFileExportCall.capability
              ),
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
            return BrowserViewModel.isCapabilityPermissionRequestValid(
                tab: current.tabs.first(where: { $0.id == id }),
                expectedReloadNonce: reloadKey,
                capability: GuestFileExportCall.capability
            )
        }
        // `BrowserViewModel.tabs` is the source of truth for a Guest session.
        // Closing, reloading (reloadNonce), or replacing the tab all publish a
        // new array, so the picker can dismiss as soon as the session is gone
        // instead of rejecting after UIKit has already copied the file.
        let tabInvalidation = viewModel.$tabs
            .filter { tabs in
                !BrowserViewModel.isCapabilityPermissionRequestValid(
                    tab: tabs.first(where: { $0.id == id }),
                    expectedReloadNonce: reloadKey,
                    capability: GuestFileExportCall.capability
                )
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

    private static func stage(_ call: GuestFileExportCall) throws -> (directory: URL, fileURL: URL) {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("ActriumGuestFileExport", isDirectory: true)
        try FileManager.default.createDirectory(
            at: root, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700]
        )
        let directory = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(
            at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700]
        )
        let fileURL = directory.appendingPathComponent(call.name, isDirectory: false)
        do {
            try call.data.write(to: fileURL, options: .atomic)
        } catch {
            try? FileManager.default.removeItem(at: directory)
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
    private let stagingDirectory: URL
    private let owningTab: () -> Bool
    private let invalidation: AnyPublisher<Void, Never>
    private weak var presenter: UIViewController?
    private weak var documentPicker: UIDocumentPickerViewController?
    private var timeoutWorkItem: DispatchWorkItem?
    private var invalidationCancellable: AnyCancellable?
    private var completion: ((Result<Bool, Error>) -> Void)?

    init(
        windowId: UUID, fileURL: URL, stagingDirectory: URL,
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
        try? FileManager.default.removeItem(at: stagingDirectory)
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
