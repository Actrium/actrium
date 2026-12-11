import React
import XCTest
@testable import Actrium

/// Covers the iOS `pickReferenced` / `pickReferencedInWindow` additions that
/// let Guests request file handles instead of inline bytes. The picker itself
/// is not exercised; argument validation and the reference reply shape are.
@MainActor
final class GuestFileImportReferencedTests: XCTestCase {
    func testPickReferencedSelectorsAreExposed() {
        let module = GuestFileImportModule()

        XCTAssertTrue(module.responds(
            to: NSSelectorFromString(
                "pickReferenced:reloadKey:source:accept:multiple:resolver:rejecter:"
            )
        ))
        XCTAssertTrue(module.responds(
            to: NSSelectorFromString(
                "pickReferencedInWindow:reloadKey:windowId:source:accept:multiple:resolver:rejecter:"
            )
        ))
    }

    func testReferenceItemDropsCacheOnlyFieldsAndAddsMIMEType() {
        let fileId = UUID().uuidString
        let reference = GuestFileImportModule.referenceItem([
            "fileId": fileId,
            "name": "photo.jpg",
            "size": 1234,
            "canPreview": true,
            "thumbnailBase64": "AAAA",
        ])

        XCTAssertEqual(reference["fileId"] as? String, fileId)
        XCTAssertEqual(reference["name"] as? String, "photo.jpg")
        XCTAssertEqual(reference["size"] as? Int, 1234)
        XCTAssertEqual(reference["type"] as? String, "image/jpeg")
        XCTAssertNil(reference["canPreview"])
        XCTAssertNil(reference["thumbnailBase64"])
    }

    func testReferenceItemDefaultsUnknownMIMETypeToEmpty() {
        let reference = GuestFileImportModule.referenceItem([
            "fileId": UUID().uuidString,
            "name": "README",
            "size": 12,
        ])

        XCTAssertEqual(reference["name"] as? String, "README")
        XCTAssertEqual(reference["type"] as? String, "")
    }

    func testUnscopedReferenceCacheIsReadableWithNilWindow() throws {
        let tabId = UUID().uuidString
        let payload = Data([0x25, 0x50, 0x44, 0x46])
        let stored = try GuestFileImportModule.cache(
            [GuestImportedFile(name: "report.pdf", data: payload, thumbnail: nil, canPreview: false)],
            tabId: tabId, reloadKey: 3, windowId: nil
        )
        defer {
            GuestFileImportModule.discardCachedFiles(forTab: UUID(uuidString: tabId)!)
        }

        let fileId = try XCTUnwrap(stored.first?["fileId"] as? String)
        let id = try XCTUnwrap(UUID(uuidString: fileId))
        let reference = GuestFileImportModule.referenceItem(try XCTUnwrap(stored.first))
        XCTAssertEqual(reference["type"] as? String, "application/pdf")

        // Unscoped picks keep a nil window id so the unscoped `accessFile`
        // lookup (which matches the window id exactly) can find them.
        let file = try GuestFileImportModule.cachedFile(id, tabId: tabId, reloadKey: 3, windowId: nil)
        XCTAssertEqual(file.data, payload)

        // A windowed lookup must not see an unscoped entry.
        XCTAssertThrowsError(
            try GuestFileImportModule.cachedFile(
                id, tabId: tabId, reloadKey: 3, windowId: UUID().uuidString
            )
        )
    }

    func testPickReferencedRejectsInvalidArguments() {
        let module = GuestFileImportModule()

        let emptyTab = pick(module, tabId: "", source: "files", reloadKey: 0)
        XCTAssertEqual(emptyTab?.code, "invalid_file_import")

        let badReload = pick(module, tabId: UUID().uuidString, source: "files", reloadKey: -1)
        XCTAssertEqual(badReload?.code, "invalid_file_import")

        let badSource = pick(module, tabId: UUID().uuidString, source: "clipboard", reloadKey: 0)
        XCTAssertEqual(badSource?.code, "invalid_file_import")
    }

    func testPickReferencedInWindowRejectsUnparsableWindow() {
        let module = GuestFileImportModule()
        var rejection: (String?, String?)?
        let settled = expectation(description: "window rejection")

        module.pickReferencedInWindow(
            UUID().uuidString,
            reloadKey: 0,
            windowId: "not-a-uuid",
            source: "files",
            accept: [],
            multiple: false,
            resolver: { _ in XCTFail("An unparsable window must not resolve") },
            rejecter: { code, message, _ in rejection = (code, message); settled.fulfill() }
        )

        wait(for: [settled], timeout: 5)
        XCTAssertEqual(rejection?.0, "file_import_failed")
        XCTAssertEqual(
            rejection?.1, "A selection dialog is already open or the tab is unavailable."
        )
    }

    // MARK: - Helpers

    private func pick(
        _ module: GuestFileImportModule, tabId: String, source: String, reloadKey: Int
    ) -> (code: String?, message: String?)? {
        var rejection: (String?, String?)?
        let settled = expectation(description: "invalid pick")
        module.pickReferenced(
            tabId,
            reloadKey: NSNumber(value: reloadKey),
            source: source,
            accept: [],
            multiple: false,
            resolver: { _ in XCTFail("Invalid arguments must not resolve") },
            rejecter: { code, message, _ in rejection = (code, message); settled.fulfill() }
        )
        wait(for: [settled], timeout: 5)
        return rejection.map { (code: $0.0, message: $0.1) }
    }
}
