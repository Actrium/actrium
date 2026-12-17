import Combine
import Foundation
import UIKit
import XCTest
import React
@testable import Actrium

/// Integration coverage for the iOS `GuestFileExport` native module.
///
/// These build a real RN runtime bridge through the production
/// `RuntimeInstance` factory (the bridge that backs
/// `NativeModules.GuestFileExport`) and drive `save` / `saveInWindow` against
/// live windows to verify window targeting, session invalidation, the staged
/// file, and the `{ saved: true/false }` promise results.
@MainActor
final class GuestFileExportBridgeTests: XCTestCase {
    // MARK: - Registration

    func testGuestFileExportIsRegisteredOnRuntimeBridge() throws {
        let instance = RuntimeInstance(fingerprint: "test.guest-file-export")
        defer { instance.destroy() }

        let rootView = instance.createRootView(initialProperties: [:])
        let rctRootView = try XCTUnwrap(
            rootView as? RCTRootView,
            "Expected RCTRootView, got \(type(of: rootView))"
        )
        let bridge = try XCTUnwrap(rctRootView.bridge, "RCTRootView bridge is nil")
        let module = try XCTUnwrap(
            bridge.module(forName: "GuestFileExport") as? NSObject,
            "NativeModules.GuestFileExport is not registered on the runtime bridge"
        )
        XCTAssertTrue(module.responds(to: saveSelector))
        XCTAssertTrue(module.responds(to: saveInWindowSelector))
        XCTAssertNotNil(bridge.module(forName: "GuestFileImport"))
    }

    private func startExport(
        _ tab: String, reloadKey: NSNumber, windowId: String, name: String, text: String,
        resolver: @escaping RCTPromiseResolveBlock, rejecter: @escaping RCTPromiseRejectBlock
    ) throws {
        let data = Data(text.utf8)
        let request = #"{"action":"write","transfer":1,"offset":0,"base64":"\#(data.base64EncodedString())"}"#
        let module = GuestFileExportModule()
        let written = expectation(description: "export chunk accepted")
        module.saveInWindow(tab, reloadKey: reloadKey, windowId: windowId, request: request, resolver: { _ in
            written.fulfill()
        }, rejecter: { _, message, _ in
            XCTFail(message ?? "Chunk rejected")
            written.fulfill()
        })
        wait(for: [written], timeout: 3)
        let finish = #"{"action":"finish","transfer":1,"offset":\#(data.count),"name":"\#(name)"}"#
        module.saveInWindow(tab, reloadKey: reloadKey, windowId: windowId, request: finish,
                            resolver: resolver, rejecter: rejecter)
    }

    func testReferenceRequiresBothGrantsInTheOwningWindow() {
        let window = UUID()
        let id = UUID()
        let store = CapabilitySessionGrantStore.shared
        defer { store.clearWindow(window) }
        let tabs = [Tab(id: id, title: "Export", permissions: ["host:file-export", "host:file-import"], reloadNonce: 0)]
        store.recordDecision(tabId: id, windowId: window, capability: GuestFileExportCall.capability, granted: true)
        XCTAssertTrue(GuestFileExportModule.authorized(tabs, id, window, 0, false))
        XCTAssertFalse(GuestFileExportModule.authorized(tabs, id, window, 0, true))
        store.recordDecision(tabId: id, windowId: window, capability: "host:file-import.pick", granted: true)
        XCTAssertTrue(GuestFileExportModule.authorized(tabs, id, window, 0, true))
        XCTAssertFalse(GuestFileExportModule.authorized(tabs, id, UUID(), 0, true))
        XCTAssertFalse(GuestFileExportModule.authorized(tabs, id, window, 1, true))
    }

    // MARK: - Window targeting

    func testSaveInWindowTargetsRequestingWindowWhenTabIdsCollide() throws {
        let scene = try currentScene()
        let tabId = UUID()
        let first = makeSession(scene: scene, tabId: tabId)
        let second = makeSession(scene: scene, tabId: tabId)
        defer {
            first.teardown()
            second.teardown()
        }
        second.window.makeKeyAndVisible()

        var resolution: [String: Any]?
        var rejection: (code: String?, message: String?)?
        let settled = expectation(description: "promise settled")

        try startExport(
            tabId.uuidString,
            reloadKey: 0,
            windowId: second.viewModel.windowId.uuidString,
            name: "report.txt", text: "window scoped",
            resolver: { resolution = $0 as? [String: Any]; settled.fulfill() },
            rejecter: { code, message, _ in rejection = (code, message); settled.fulfill() }
        )

        let picker = try XCTUnwrap(
            pump { second.presentedPicker() },
            "The requesting window did not present the export picker"
        )
        XCTAssertNil(first.presentedPicker(), "The other window must not present the picker")
        XCTAssertNil(rejection)

        (picker.delegate as? UIDocumentPickerDelegate)?.documentPickerWasCancelled?(picker)

        wait(for: [settled], timeout: 5)
        XCTAssertNil(rejection)
        XCTAssertEqual(resolution?["saved"] as? Bool, false)
    }

    // MARK: - Session lifecycle

    func testExportIsCancelledWhenOwningSessionInvalidated() throws {
        let scene = try currentScene()
        let session = makeSession(scene: scene, tabId: UUID())
        defer { session.teardown() }

        var rejection: (code: String?, message: String?)?
        let settled = expectation(description: "promise rejected")

        try startExport(
            session.tabId.uuidString,
            reloadKey: 0,
            windowId: session.viewModel.windowId.uuidString,
            name: "report.txt", text: "invalidate",
            resolver: { _ in XCTFail("An invalidated session must not resolve") },
            rejecter: { code, message, _ in rejection = (code, message); settled.fulfill() }
        )

        _ = try XCTUnwrap(pump { session.presentedPicker() }, "Picker was not presented")
        XCTAssertNotNil(session.stagedFile(named: "report.txt"))

        // Simulate the Guest reloading while the picker is open: a new reload
        // nonce invalidates the session that requested the export.
        session.viewModel.tabs[0].reloadNonce += 1

        wait(for: [settled], timeout: 5)
        XCTAssertEqual(rejection?.code, "file_export_failed")
        XCTAssertEqual(rejection?.message, "File export is unavailable for this tab or file.")
        _ = pump { session.presentedPicker() == nil ? true : nil }
        XCTAssertNil(session.presentedPicker(), "Pending picker must be dismissed")
        XCTAssertNil(session.stagedFile(named: "report.txt"), "Staging must be cleaned up")
    }

    func testExportIsCancelledWhenOwningWindowIsReleased() throws {
        let scene = try currentScene()
        let session = makeSession(scene: scene, tabId: UUID())
        defer { session.teardown() }

        var rejection: (code: String?, message: String?)?
        let settled = expectation(description: "promise rejected")

        try startExport(
            session.tabId.uuidString,
            reloadKey: 0,
            windowId: session.viewModel.windowId.uuidString,
            name: "report.txt", text: "released window",
            resolver: { _ in XCTFail("A released window must not resolve") },
            rejecter: { code, message, _ in rejection = (code, message); settled.fulfill() }
        )

        _ = try XCTUnwrap(pump { session.presentedPicker() }, "Picker was not presented")
        XCTAssertNotNil(session.stagedFile(named: "report.txt"))

        // `BrowserViewModel.deinit` releases the window's runtime views and
        // Guest resources without changing `tabs`.
        BrowserViewModel.releaseGuestResources(windowId: session.viewModel.windowId)

        wait(for: [settled], timeout: 5)
        XCTAssertEqual(rejection?.code, "file_export_failed")
        XCTAssertEqual(rejection?.message, "File export is unavailable for this tab or file.")
        _ = pump { session.presentedPicker() == nil ? true : nil }
        XCTAssertNil(session.presentedPicker(), "Pending picker must be dismissed")
        XCTAssertNil(session.stagedFile(named: "report.txt"), "Staging must be cleaned up")

        // The process-wide exporter slot must be free for the next window.
        let next = makeSession(scene: scene, tabId: UUID(), fingerprint: "script.export-window-next")
        defer { next.teardown() }
        try startExportAndCancel(next, name: "next.txt")
    }

    func testExportIsCancelledWhenRuntimeBridgeInvalidated() throws {
        let scene = try currentScene()
        let tabId = UUID()
        let fingerprint = "script.export-bridge-invalidate"
        let session = makeSession(scene: scene, tabId: tabId, fingerprint: fingerprint)
        defer { session.teardown() }

        var rejection: (code: String?, message: String?)?
        let settled = expectation(description: "promise rejected")

        try startExport(
            session.tabId.uuidString,
            reloadKey: 0,
            windowId: session.viewModel.windowId.uuidString,
            name: "report.txt", text: "invalidated bridge",
            resolver: { _ in XCTFail("An invalidated bridge must not resolve") },
            rejecter: { code, message, _ in rejection = (code, message); settled.fulfill() }
        )

        _ = try XCTUnwrap(pump { session.presentedPicker() }, "Picker was not presented")
        XCTAssertNotNil(session.stagedFile(named: "report.txt"))

        // The runtime watchdog invalidates the bridge while leaving the tab
        // metadata untouched, so the tab-array subscription never fires.
        let instance = RuntimeInstancePool.shared.instance(
            for: tabId, windowId: session.viewModel.windowId, fingerprint: fingerprint
        )
        instance.destroy()

        wait(for: [settled], timeout: 5)
        XCTAssertEqual(rejection?.code, "file_export_failed")
        XCTAssertEqual(rejection?.message, "File export is unavailable for this tab or file.")
        _ = pump { session.presentedPicker() == nil ? true : nil }
        XCTAssertNil(session.presentedPicker(), "Pending picker must be dismissed")
        XCTAssertNil(session.stagedFile(named: "report.txt"), "Staging must be cleaned up")

        let next = makeSession(scene: scene, tabId: UUID(), fingerprint: "script.export-bridge-next")
        defer { next.teardown() }
        try startExportAndCancel(next, name: "next.txt")
    }

    func testExportIsCancelledWhenTabRebuildsBeforeInvalidationDelivery() throws {
        let scene = try currentScene()
        let tabId = UUID()
        let fingerprint = "script.export-bridge-rebuild"
        let session = makeSession(scene: scene, tabId: tabId, fingerprint: fingerprint)
        defer { session.teardown() }
        let windowId = session.viewModel.windowId

        var rejection: (code: String?, message: String?)?
        let settled = expectation(description: "promise rejected")

        try startExport(
            session.tabId.uuidString,
            reloadKey: 0,
            windowId: windowId.uuidString,
            name: "report.txt", text: "rebuild",
            resolver: { _ in XCTFail("A rebuilt Guest must not resolve the old export") },
            rejecter: { code, message, _ in rejection = (code, message); settled.fulfill() }
        )

        _ = try XCTUnwrap(pump { session.presentedPicker() }, "Picker was not presented")
        let exported = RuntimeInstancePool.shared.instance(
            for: tabId, windowId: windowId, fingerprint: fingerprint
        )

        // Mirror the watchdog rebuild: destroy the owning bridge while keeping
        // the tab metadata, then immediately cache the tab's replacement root.
        // The invalidation notification is still queued on the main queue, so a
        // cache-based filter would see a live root and drop the signal.
        RuntimeInstancePool.shared.destroyTab(tabId: tabId, windowId: windowId)
        RuntimeInstancePool.shared.evictAllIdleInstances(reason: "export rebuild test")
        let replacement = RuntimeInstancePool.shared.instance(
            for: tabId, windowId: windowId, fingerprint: fingerprint
        )
        XCTAssertFalse(replacement === exported, "The rebuild must allocate a fresh instance")
        _ = replacement.loadContent(
            tabId: tabId, windowId: windowId, config: [:], rootViewProvider: { _ in UIView() }
        )
        XCTAssertNotNil(
            RuntimeInstancePool.shared.cachedView(tabId: tabId, windowId: windowId),
            "The replacement root must exist before the notification is delivered"
        )

        wait(for: [settled], timeout: 5)
        XCTAssertEqual(rejection?.code, "file_export_failed")
        XCTAssertEqual(rejection?.message, "File export is unavailable for this tab or file.")
        _ = pump { session.presentedPicker() == nil ? true : nil }
        XCTAssertNil(session.presentedPicker(), "Pending picker must be dismissed")
        XCTAssertNil(session.stagedFile(named: "report.txt"), "Staging must be cleaned up")
    }

    // MARK: - Save flow

    func testSaveResolvesSavedFalseOnCancelAndCleansStaging() throws {
        let scene = try currentScene()
        let session = makeSession(scene: scene, tabId: UUID())
        defer { session.teardown() }

        var resolution: [String: Any]?
        let settled = expectation(description: "promise settled")

        try startExport(
            session.tabId.uuidString,
            reloadKey: 0,
            windowId: session.viewModel.windowId.uuidString,
            name: "report.txt", text: "hello export",
            resolver: { resolution = $0 as? [String: Any]; settled.fulfill() },
            rejecter: { _, message, _ in XCTFail("Cancel must not reject: \(message ?? "")") }
        )

        let picker = try XCTUnwrap(pump { session.presentedPicker() })
        let staged = try XCTUnwrap(session.stagedFile(named: "report.txt"))
        XCTAssertEqual(try Data(contentsOf: staged), Data("hello export".utf8))

        (picker.delegate as? UIDocumentPickerDelegate)?.documentPickerWasCancelled?(picker)

        wait(for: [settled], timeout: 5)
        XCTAssertEqual(resolution?["saved"] as? Bool, false)
        XCTAssertNil(session.stagedFile(named: "report.txt"))
    }

    func testSaveResolvesSavedTrueWhenPickerPicks() throws {
        let scene = try currentScene()
        let session = makeSession(scene: scene, tabId: UUID())
        defer { session.teardown() }

        var resolution: [String: Any]?
        let settled = expectation(description: "promise settled")

        try startExport(
            session.tabId.uuidString,
            reloadKey: 0,
            windowId: session.viewModel.windowId.uuidString,
            name: "report.txt", text: "hello export",
            resolver: { resolution = $0 as? [String: Any]; settled.fulfill() },
            rejecter: { _, message, _ in XCTFail("Pick must not reject: \(message ?? "")") }
        )

        let picker = try XCTUnwrap(pump { session.presentedPicker() })
        (picker.delegate as? UIDocumentPickerDelegate)?
            .documentPicker?(picker, didPickDocumentsAt: [URL(fileURLWithPath: "/tmp/picked-report.txt")])

        wait(for: [settled], timeout: 5)
        XCTAssertEqual(resolution?["saved"] as? Bool, true)
        XCTAssertNil(session.stagedFile(named: "report.txt"))
    }

    // MARK: - Environment

    private var saveSelector: Selector {
        NSSelectorFromString("save:reloadKey:request:resolver:rejecter:")
    }

    private var saveInWindowSelector: Selector {
        NSSelectorFromString("saveInWindow:reloadKey:windowId:request:resolver:rejecter:")
    }

    @MainActor
    private final class Session {
        let viewModel: BrowserViewModel
        let window: UIWindow
        let rootViewController: UIViewController
        let tabId: UUID

        init(
            viewModel: BrowserViewModel, window: UIWindow,
            rootViewController: UIViewController, tabId: UUID
        ) {
            self.viewModel = viewModel
            self.window = window
            self.rootViewController = rootViewController
            self.tabId = tabId
        }

        func presentedPicker() -> UIDocumentPickerViewController? {
            rootViewController.presentedViewController as? UIDocumentPickerViewController
        }

        func stagedFile(named name: String) -> URL? {
            let root = FileManager.default.temporaryDirectory
                .appendingPathComponent("ActriumGuestFileExport", isDirectory: true)
            guard let dirs = try? FileManager.default.contentsOfDirectory(
                at: root, includingPropertiesForKeys: nil
            ) else { return nil }
            for dir in dirs {
                let candidate = dir.appendingPathComponent(name)
                if FileManager.default.fileExists(atPath: candidate.path) {
                    return candidate
                }
            }
            return nil
        }

        func teardown() {
            rootViewController.presentedViewController?.dismiss(animated: false)
            viewModel.tabs = []
            RuntimeInstancePool.shared.destroyTab(tabId: tabId, windowId: viewModel.windowId)
            window.isHidden = true
        }
    }

    private func currentScene() throws -> UIWindowScene {
        try XCTUnwrap(
            UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        )
    }

    private func makeSession(
        scene: UIWindowScene, tabId: UUID, fingerprint: String = "script.export-test"
    ) -> Session {
        let viewModel = BrowserViewModel()
        let tab = Tab(
            id: tabId,
            title: "File export",
            permissions: ["host:file-export"],
            reloadNonce: 0
        )
        viewModel.tabs = [tab]
        XCTAssertTrue(viewModel.resolveCapabilityPermission(
            tabId: tabId, capability: GuestFileExportCall.capability, granted: true, expectedReloadNonce: 0
        ))

        // Register a cached root view without spinning up a Metro-backed
        // bridge; `owningSession` only needs a view attached to a window.
        let rootView = RuntimeInstancePool.shared
            .instance(for: tabId, windowId: viewModel.windowId, fingerprint: fingerprint)
            .loadContent(
                tabId: tabId,
                windowId: viewModel.windowId,
                config: [:],
                rootViewProvider: { _ in UIView() }
            )

        let window = UIWindow(windowScene: scene)
        let rootViewController = UIViewController()
        window.rootViewController = rootViewController
        window.addSubview(rootView)
        window.makeKeyAndVisible()

        return Session(
            viewModel: viewModel,
            window: window,
            rootViewController: rootViewController,
            tabId: tabId
        )
    }

    /// Starts a fresh export and cancels it, proving the process-wide exporter
    /// slot was released by the previous teardown.
    private func startExportAndCancel(_ session: Session, name: String) throws {
        var resolution: [String: Any]?
        let settled = expectation(description: "follow-up export settled")
        try startExport(
            session.tabId.uuidString,
            reloadKey: 0,
            windowId: session.viewModel.windowId.uuidString,
            name: name, text: "follow up",
            resolver: { resolution = $0 as? [String: Any]; settled.fulfill() },
            rejecter: { _, message, _ in
                XCTFail("Follow-up export must start: \(message ?? "")")
                settled.fulfill()
            }
        )
        let picker = try XCTUnwrap(
            pump { session.presentedPicker() },
            "A later export must present after the previous session ended"
        )
        (picker.delegate as? UIDocumentPickerDelegate)?.documentPickerWasCancelled?(picker)
        wait(for: [settled], timeout: 5)
        XCTAssertEqual(resolution?["saved"] as? Bool, false)
    }

    private func pump<T>(timeout: TimeInterval = 5, _ body: () -> T?) -> T? {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if let value = body() { return value }
            RunLoop.current.run(until: Date().addingTimeInterval(0.02))
        }
        return body()
    }
}
