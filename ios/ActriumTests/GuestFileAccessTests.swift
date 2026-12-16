import QuickLook
import React
import UIKit
import XCTest
@testable import Actrium

/// Covers the iOS `GuestFileImport.accessFile` implementation of the shared
/// `host:file-import.read` / `.thumbnail` contract. The attachment cache is
/// seeded directly so tests can exercise file access without a document picker.
@MainActor
final class GuestFileAccessTests: XCTestCase {
    func testReadReturnsBoundedChunks() throws {
        let tabId = UUID()
        let windowId = UUID()
        let payload = Data((0..<(600 * 1024)).map { UInt8(truncatingIfNeeded: $0) })
        let fileId = try seed(payload, tabId: tabId, windowId: windowId)
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }
        let module = GuestFileImportModule()

        let first = access(
            module, tabId: tabId, windowId: windowId, operation: "read", fileId: fileId, offset: 0
        )
        XCTAssertNil(first.rejected)
        XCTAssertEqual(try decoded(first), payload.prefix(GuestFileAccess.chunkBytes))

        let second = access(
            module, tabId: tabId, windowId: windowId, operation: "read", fileId: fileId,
            offset: GuestFileAccess.chunkBytes
        )
        XCTAssertNil(second.rejected)
        XCTAssertEqual(
            try decoded(second),
            payload.subdata(in: GuestFileAccess.chunkBytes..<(2 * GuestFileAccess.chunkBytes))
        )

        let tail = access(
            module, tabId: tabId, windowId: windowId, operation: "read", fileId: fileId,
            offset: 512 * 1024
        )
        XCTAssertNil(tail.rejected)
        XCTAssertEqual(try decoded(tail), payload.suffix(88 * 1024))

        let end = access(
            module, tabId: tabId, windowId: windowId, operation: "read", fileId: fileId,
            offset: payload.count
        )
        XCTAssertNil(end.rejected)
        XCTAssertEqual(try decoded(end), Data())
    }

    func testReadRejectsOffsetPastEnd() throws {
        let tabId = UUID()
        let windowId = UUID()
        let payload = Data(repeating: 1, count: 1024)
        let fileId = try seed(payload, tabId: tabId, windowId: windowId)
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }

        let outcome = access(
            GuestFileImportModule(), tabId: tabId, windowId: windowId, operation: "read",
            fileId: fileId, offset: payload.count + 1
        )

        XCTAssertEqual(outcome.rejected?.0, "file_access_failed")
        XCTAssertEqual(outcome.rejected?.1, "Invalid selected file read offset.")
    }

    func testReadRejectsUnknownOrMismatchedAttachment() throws {
        let tabId = UUID()
        let windowId = UUID()
        let fileId = try seed(Data(repeating: 2, count: 32), tabId: tabId, windowId: windowId)
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }
        let module = GuestFileImportModule()

        let unknown = access(
            module, tabId: tabId, windowId: windowId, operation: "read", fileId: UUID().uuidString
        )
        XCTAssertEqual(unknown.rejected?.0, "file_access_failed")
        XCTAssertEqual(unknown.rejected?.1, "This attachment is unavailable in the current document.")

        let staleReload = access(
            module, tabId: tabId, windowId: windowId, reloadKey: 8, operation: "read", fileId: fileId
        )
        XCTAssertEqual(staleReload.rejected?.0, "file_access_failed")

        let otherTab = access(
            module, tabId: UUID(), windowId: windowId, operation: "read", fileId: fileId
        )
        XCTAssertEqual(otherTab.rejected?.0, "file_access_failed")
    }

    func testAccessAndReleaseRequireOwningWindow() throws {
        let tabId = UUID()
        let ownerWindow = UUID()
        let otherWindow = UUID()
        let fileId = try seed(Data(repeating: 4, count: 64), tabId: tabId, windowId: ownerWindow)
        let otherFileId = try seed(Data(repeating: 5, count: 64), tabId: tabId, windowId: otherWindow)
        defer {
            GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: ownerWindow)
            GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: otherWindow)
        }
        let module = GuestFileImportModule()

        // The other window shares the tab id and reload key and holds its own
        // file id, but it must not read or release the owner's snapshot.
        let crossRead = access(
            module, tabId: tabId, windowId: otherWindow, operation: "read", fileId: fileId
        )
        XCTAssertEqual(crossRead.rejected?.0, "file_access_failed")
        XCTAssertEqual(crossRead.rejected?.1, "This attachment is unavailable in the current document.")

        let crossRelease = access(
            module, tabId: tabId, windowId: otherWindow, operation: "release", fileId: fileId
        )
        XCTAssertEqual(crossRelease.rejected?.0, "file_access_failed")

        let preview = access(
            module, tabId: tabId, windowId: otherWindow, operation: "preview", fileId: fileId
        )
        XCTAssertEqual(preview.rejected?.0, "file_access_failed")

        // The owning window still reads and releases its snapshot.
        let ownRead = access(
            module, tabId: tabId, windowId: ownerWindow, operation: "read", fileId: fileId
        )
        XCTAssertNil(ownRead.rejected)
        XCTAssertFalse(try decoded(ownRead).isEmpty)

        let ownRelease = access(
            module, tabId: tabId, windowId: ownerWindow, operation: "release", fileId: fileId
        )
        XCTAssertTrue(ownRelease.resolved)
        XCTAssertNil(ownRelease.rejected)

        // The second window keeps its own snapshot throughout.
        let otherRead = access(
            module, tabId: tabId, windowId: otherWindow, operation: "read", fileId: otherFileId
        )
        XCTAssertNil(otherRead.rejected)
        XCTAssertFalse(try decoded(otherRead).isEmpty)
    }

    func testImageProducesBoundedThumbnailAndPreview() throws {
        let tabId = UUID()
        let windowId = UUID()
        let fileId = try seed(
            jpegData(), name: "photo.jpg", tabId: tabId, windowId: windowId
        )
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }
        let module = GuestFileImportModule()

        let thumbnail = try decoded(
            access(
                module, tabId: tabId, windowId: windowId, operation: "thumbnail", fileId: fileId
            ).value
        )
        XCTAssertFalse(thumbnail.isEmpty)
        XCTAssertLessThanOrEqual(thumbnail.count, GuestFileAccess.thumbnailBytes)
        XCTAssertEqual(Array(thumbnail.prefix(2)), [0xFF, 0xD8], "Thumbnails must be JPEG.")

        let preview = try decoded(
            access(module, tabId: tabId, windowId: windowId, operation: "image", fileId: fileId).value
        )
        XCTAssertFalse(preview.isEmpty)
        XCTAssertLessThanOrEqual(preview.count, GuestFileAccess.previewBytes)
    }

    func testPreviewRendersAreBounded() throws {
        let tabId = UUID()
        let windowId = UUID()
        let fileId = try seed(
            jpegData(), name: "photo.jpg", tabId: tabId, windowId: windowId
        )
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }
        let module = GuestFileImportModule()
        let total = GuestFileImportModule.maxRendersInFlight + 1

        // Issue every request before draining the main queue so the first
        // `maxRendersInFlight` reservations fill the cap before any render can
        // finish and release a slot.
        var resolved = 0
        var busy = 0
        let settled = expectation(description: "preview renders settle")
        settled.expectedFulfillmentCount = total
        for _ in 0..<total {
            module.accessFileInWindow(
                tabId.uuidString,
                reloadKey: NSNumber(value: 7),
                windowId: windowId.uuidString,
                operation: "thumbnail",
                fileId: fileId,
                offset: NSNumber(value: 0),
                resolver: { _ in
                    resolved += 1
                    settled.fulfill()
                },
                rejecter: { code, message, _ in
                    XCTAssertEqual(code, "file_access_failed")
                    XCTAssertEqual(message, "Too many attachment previews are loading. Try again.")
                    busy += 1
                    settled.fulfill()
                }
            )
        }
        wait(for: [settled], timeout: 10)

        XCTAssertEqual(busy, 1, "One request beyond the in-flight cap must be rejected.")
        XCTAssertEqual(resolved, total - 1)
    }

    func testCachedThumbnailIsServedWhileRenderQueueIsFull() throws {
        let tabId = UUID()
        let windowId = UUID()
        let cachedThumbnail = Data(repeating: 0xAB, count: 48)
        let fileId = try seed(
            jpegData(), name: "photo.jpg", thumbnail: cachedThumbnail, tabId: tabId,
            windowId: windowId
        )
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }
        let module = GuestFileImportModule()
        let fillers = GuestFileImportModule.maxRendersInFlight

        // Fill every render slot with `.image` work, then request the cached
        // thumbnail in the same burst before the main queue can release a slot.
        var imageResolved = 0
        var resolvedThumbnail: Data?
        var rejections: [String] = []
        let settled = expectation(description: "access settles")
        settled.expectedFulfillmentCount = fillers + 1

        for _ in 0..<fillers {
            module.accessFileInWindow(
                tabId.uuidString, reloadKey: NSNumber(value: 7), windowId: windowId.uuidString,
                operation: "image", fileId: fileId, offset: NSNumber(value: 0),
                resolver: { _ in imageResolved += 1; settled.fulfill() },
                rejecter: { code, _, _ in rejections.append(code ?? "nil"); settled.fulfill() }
            )
        }
        module.accessFileInWindow(
            tabId.uuidString, reloadKey: NSNumber(value: 7), windowId: windowId.uuidString,
            operation: "thumbnail", fileId: fileId, offset: NSNumber(value: 0),
            resolver: { value in
                resolvedThumbnail = Data(base64Encoded: value as? String ?? "")
                settled.fulfill()
            },
            rejecter: { code, _, _ in rejections.append(code ?? "nil"); settled.fulfill() }
        )

        wait(for: [settled], timeout: 10)

        XCTAssertEqual(imageResolved, fillers)
        XCTAssertEqual(
            resolvedThumbnail, cachedThumbnail,
            "A cached thumbnail must be returned without a render slot."
        )
        XCTAssertTrue(rejections.isEmpty, "No request may be rejected: \(rejections)")
    }

    func testImageReturnsNilForNonRasterAttachment() throws {
        let tabId = UUID()
        let windowId = UUID()
        let fileId = try seed(
            Data("plain text".utf8), name: "notes.txt", tabId: tabId, windowId: windowId
        )
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }

        let outcome = access(
            GuestFileImportModule(), tabId: tabId, windowId: windowId, operation: "thumbnail",
            fileId: fileId
        )

        XCTAssertTrue(outcome.resolved)
        XCTAssertNil(outcome.rejected)
        XCTAssertNil(outcome.value)
    }

    func testTextPreviewReturnsOnlyBoundedSnapshots() throws {
        let tab = UUID()
        let window = UUID()
        defer { GuestFileImportModule.discardCachedFiles(forTab: tab, windowId: window) }
        for size in [0, 65536, 65537] {
            let data = Data(repeating: 65, count: size)
            let id = try seed(data, name: "notes.MD", tabId: tab, windowId: window)
            let result = access(GuestFileImportModule(), tabId: tab, windowId: window, operation: "preview", fileId: id)
            let payload = try XCTUnwrap(result.value as? [String: Any])
            XCTAssertEqual(payload["name"] as? String, "notes.MD")
            if size > 65536 {
                XCTAssertTrue(payload["text"] is NSNull)
            } else {
                XCTAssertEqual(payload["text"] as? String, String(decoding: data, as: UTF8.self))
            }
        }
    }

    func testUnsupportedDocumentIsRejectedBeforePresentation() throws {
        let tabId = UUID()
        let windowId = UUID()
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }
        for name in ["profile.mobileconfig", "setup.pkg", "page.html", "photo.pdf.sh", "unknown"] {
            let id = try seed(Data([1]), name: name, tabId: tabId, windowId: windowId)
            let result = access(GuestFileImportModule(), tabId: tabId, windowId: windowId,
                                operation: "preview", fileId: id)
            XCTAssertEqual(result.rejected?.1, "This file type is not supported for preview.")
        }
    }

    func testRepeatedVideoPreparationSharesTheWriteAndReleaseRemovesTheFile() async throws {
        let tab = UUID(), window = UUID()
        let data = Data([1, 2, 3])
        let id = try seed(data, name: "clip.mp4", tabId: tab, windowId: window)
        let fileId = try XCTUnwrap(UUID(uuidString: id))
        defer { GuestFileImportModule.discardCachedFiles(forTab: tab, windowId: window) }
        func prepare() throws -> Task<URL, Error> {
            try GuestFileImportModule.prepareDocument(fileId, tabId: tab.uuidString, reloadKey: 7,
                                                      windowId: window.uuidString)
        }
        // No suspension between requests: the first main-actor task cannot have finished.
        let first = try prepare()
        let second = try prepare()
        XCTAssertEqual(first, second)
        let url = try await second.value
        XCTAssertEqual(try Data(contentsOf: url), data)
        GuestFileImportModule.discardCachedFiles(forTab: tab, windowId: window)
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
        XCTAssertThrowsError(try prepare())
    }

    func testReleaseDuringSharedPreparationInvalidatesBothWaiters() async throws {
        let tab = UUID(), window = UUID()
        let id = try seed(Data([1]), name: "clip.mp4", tabId: tab, windowId: window)
        let fileId = try XCTUnwrap(UUID(uuidString: id))
        let tasks = try (0..<2).map { _ in
            try GuestFileImportModule.prepareDocument(fileId, tabId: tab.uuidString, reloadKey: 7,
                                                      windowId: window.uuidString)
        }
        GuestFileImportModule.discardCachedFiles(forTab: tab, windowId: window)
        for task in tasks {
            if case .success = await task.result { XCTFail("Released file became available") }
        }
    }

    func testStaleVideoCloseKeepsTheReplacement() {
        let replacement = GuestVideoPreview(session: 2)
        var current: GuestVideoPreview? = replacement
        current = current?.closing(session: 1)
        XCTAssertTrue(current === replacement)
        current = current?.closing(session: 2)
        XCTAssertNil(current)
    }

    func testVideoPlacementChecksScopeAndRejectsNonVideoAttachments() throws {
        let tab = UUID()
        let window = UUID()
        let id = try seed(Data([0]), name: "file.txt", tabId: tab, windowId: window)
        defer { GuestFileImportModule.discardCachedFiles(forTab: tab, windowId: window) }
        let module = GuestFileImportModule()
        for owner in [window, UUID()] {
            let settled = expectation(description: "reject an invalid video mount")
            module.setPreviewLayoutInWindow(
                tab.uuidString, reloadKey: 7, windowId: owner.uuidString, fileId: id,
                placement: ["session": 1, "top": 52],
                resolver: { _ in XCTFail("Unexpected player"); settled.fulfill() },
                rejecter: { code, _, _ in
                    XCTAssertEqual(code, "file_access_failed")
                    settled.fulfill()
                }
            )
            wait(for: [settled], timeout: 3)
        }
    }

    func testPDFPageRequiresAnOwnedPDFAndValidIndex() throws {
        let tab = UUID()
        let window = UUID()
        defer { GuestFileImportModule.discardCachedFiles(forTab: tab, windowId: window) }
        let renderer = UIGraphicsPDFRenderer(bounds: CGRect(x: 0, y: 0, width: 240, height: 360))
        let data = renderer.pdfData { context in context.beginPage() }
        let module = GuestFileImportModule()
        let id = try seed(data, name: "book.PDF", tabId: tab, windowId: window)
        let page = access(module, tabId: tab, windowId: window, operation: "pdfPage", fileId: id)
        XCTAssertEqual((page.value as? [String: Any])?["count"] as? Int, 1)
        XCTAssertNotNil(access(module, tabId: tab, windowId: window, operation: "pdfPage", fileId: id, offset: 1).rejected)
        XCTAssertNotNil(access(module, tabId: tab, windowId: UUID(), operation: "pdfPage", fileId: id).rejected)
    }

    func testReleaseDismissesOfficePreviewBeforeRemovingItsDocument() throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let tabId = UUID()
        let model = BrowserViewModel()
        model.tabs = [Tab(id: tabId, title: "Preview", reloadNonce: 7)]
        model.currentTabId = tabId
        let root = RuntimeInstancePool.shared.instance(
            for: tabId, windowId: model.windowId, fingerprint: "script.preview-test"
        ).loadContent(tabId: tabId, windowId: model.windowId, config: [:], rootViewProvider: { _ in UIView() })
        let window = UIWindow(windowScene: scene)
        let presenter = UIViewController()
        window.rootViewController = presenter
        window.addSubview(root)
        window.makeKeyAndVisible()
        defer {
            GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: model.windowId)
            presenter.presentedViewController?.dismiss(animated: false)
            model.tabs = []
            RuntimeInstancePool.shared.destroyTab(tabId: tabId, windowId: model.windowId)
            window.isHidden = true
        }

        let id = try seed(Data([1]), name: "sample.docx", tabId: tabId, windowId: model.windowId)
        let module = GuestFileImportModule()
        let opened = access(module, tabId: tabId, windowId: model.windowId, operation: "preview", fileId: id)
        XCTAssertTrue(opened.resolved)
        let controller = try XCTUnwrap(presenter.presentedViewController as? QLPreviewController)
        let url = try XCTUnwrap(controller.dataSource?.previewController(controller, previewItemAt: 0).previewItemURL)
        XCTAssertTrue(FileManager.default.fileExists(atPath: url.path))
        let released = access(module, tabId: tabId, windowId: model.windowId, operation: "release", fileId: id)
        XCTAssertTrue(released.resolved)
        if presenter.presentedViewController === controller {
            XCTAssertNotNil(controller.dataSource)
            XCTAssertTrue(FileManager.default.fileExists(atPath: url.path))
        }
        let deadline = Date().addingTimeInterval(5)
        while FileManager.default.fileExists(atPath: url.path) && Date() < deadline {
            RunLoop.current.run(until: Date().addingTimeInterval(0.02))
        }
        XCTAssertNil(presenter.presentedViewController)
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
    }

    func testReleaseDiscardsAttachment() throws {
        let tabId = UUID()
        let windowId = UUID()
        let fileId = try seed(Data(repeating: 3, count: 64), tabId: tabId, windowId: windowId)
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }
        let module = GuestFileImportModule()

        let released = access(
            module, tabId: tabId, windowId: windowId, operation: "release", fileId: fileId
        )
        XCTAssertTrue(released.resolved)
        XCTAssertNil(released.rejected)

        let read = access(
            module, tabId: tabId, windowId: windowId, operation: "read", fileId: fileId
        )
        XCTAssertEqual(read.rejected?.0, "file_access_failed")

        let again = access(
            module, tabId: tabId, windowId: windowId, operation: "release", fileId: fileId
        )
        XCTAssertTrue(again.resolved, "Releasing an already released attachment must be idempotent.")
        XCTAssertNil(again.rejected)
    }

    func testAccessFileSelectorsAreExposed() {
        let module = GuestFileImportModule()
        XCTAssertTrue(
            module.responds(
                to: NSSelectorFromString(
                    "accessFile:reloadKey:operation:fileId:offset:resolver:rejecter:"
                )
            )
        )
        XCTAssertTrue(
            module.responds(
                to: NSSelectorFromString(
                    "accessFileInWindow:reloadKey:windowId:operation:fileId:offset:resolver:rejecter:"
                )
            )
        )
    }

    // MARK: - Helpers

    private struct Outcome {
        let value: Any?
        let resolved: Bool
        let rejected: (String?, String?)?
    }

    private func seed(
        _ data: Data, name: String = "report.bin", thumbnail: Data? = nil, tabId: UUID,
        reloadKey: Int = 7, windowId: UUID
    ) throws -> String {
        let files = [
            GuestImportedFile(name: name, data: data, thumbnail: thumbnail, canPreview: false),
        ]
        let stored = try GuestFileImportModule.cache(
            files, tabId: tabId.uuidString, reloadKey: reloadKey, windowId: windowId.uuidString
        )
        return try XCTUnwrap(stored.first?["fileId"] as? String)
    }

    private func access(
        _ module: GuestFileImportModule, tabId: UUID, windowId: UUID, reloadKey: Int = 7,
        operation: String, fileId: String, offset: Int = 0
    ) -> Outcome {
        var value: Any?
        var resolved = false
        var rejection: (String?, String?)?
        let settled = expectation(description: "access \(operation)")
        module.accessFileInWindow(
            tabId.uuidString,
            reloadKey: NSNumber(value: reloadKey),
            windowId: windowId.uuidString,
            operation: operation,
            fileId: fileId,
            offset: NSNumber(value: offset),
            resolver: {
                value = $0
                resolved = true
                settled.fulfill()
            },
            rejecter: { code, message, _ in
                rejection = (code, message)
                settled.fulfill()
            }
        )
        wait(for: [settled], timeout: 5)
        return Outcome(value: value, resolved: resolved, rejected: rejection)
    }

    private func decoded(_ outcome: Outcome) throws -> Data {
        try decoded(outcome.value)
    }

    private func decoded(_ value: Any?) throws -> Data {
        try XCTUnwrap(Data(base64Encoded: try XCTUnwrap(value as? String)))
    }

    private func jpegData() -> Data {
        let size = CGSize(width: 96, height: 64)
        let renderer = UIGraphicsImageRenderer(size: size)
        let image = renderer.image { context in
            UIColor.systemBlue.setFill()
            context.fill(CGRect(origin: .zero, size: size))
        }
        return image.jpegData(compressionQuality: 0.85)!
    }
}
