import React
import UIKit
import XCTest
@testable import Actrium

/// Covers the iOS `GuestFileImport.accessFile` implementation of the shared
/// `host:file-import.read` / `.thumbnail` contract. The attachment cache is
/// seeded directly because presenting a document picker is not required to
/// exercise the access path.
@MainActor
final class GuestFileAccessTests: XCTestCase {
    func testReadReturnsBoundedChunks() throws {
        let tabId = UUID()
        let windowId = UUID()
        let payload = Data((0..<(600 * 1024)).map { UInt8(truncatingIfNeeded: $0) })
        let fileId = try seed(payload, tabId: tabId, windowId: windowId)
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }
        let module = GuestFileImportModule()

        let first = access(module, tabId: tabId, operation: "read", fileId: fileId, offset: 0)
        XCTAssertNil(first.rejected)
        XCTAssertEqual(try decoded(first), payload.prefix(GuestFileAccess.chunkBytes))

        let second = access(
            module, tabId: tabId, operation: "read", fileId: fileId, offset: GuestFileAccess.chunkBytes
        )
        XCTAssertNil(second.rejected)
        XCTAssertEqual(
            try decoded(second),
            payload.subdata(in: GuestFileAccess.chunkBytes..<(2 * GuestFileAccess.chunkBytes))
        )

        let tail = access(
            module, tabId: tabId, operation: "read", fileId: fileId, offset: 512 * 1024
        )
        XCTAssertNil(tail.rejected)
        XCTAssertEqual(try decoded(tail), payload.suffix(88 * 1024))

        let end = access(module, tabId: tabId, operation: "read", fileId: fileId, offset: payload.count)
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
            GuestFileImportModule(), tabId: tabId, operation: "read", fileId: fileId,
            offset: payload.count + 1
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

        let unknown = access(module, tabId: tabId, operation: "read", fileId: UUID().uuidString)
        XCTAssertEqual(unknown.rejected?.0, "file_access_failed")
        XCTAssertEqual(unknown.rejected?.1, "This attachment is unavailable in the current document.")

        let staleReload = access(
            module, tabId: tabId, reloadKey: 8, operation: "read", fileId: fileId
        )
        XCTAssertEqual(staleReload.rejected?.0, "file_access_failed")

        let otherTab = access(
            module, tabId: UUID(), operation: "read", fileId: fileId
        )
        XCTAssertEqual(otherTab.rejected?.0, "file_access_failed")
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
            access(module, tabId: tabId, operation: "thumbnail", fileId: fileId).value
        )
        XCTAssertFalse(thumbnail.isEmpty)
        XCTAssertLessThanOrEqual(thumbnail.count, GuestFileAccess.thumbnailBytes)
        XCTAssertEqual(Array(thumbnail.prefix(2)), [0xFF, 0xD8], "Thumbnails must be JPEG.")

        let preview = try decoded(
            access(module, tabId: tabId, operation: "image", fileId: fileId).value
        )
        XCTAssertFalse(preview.isEmpty)
        XCTAssertLessThanOrEqual(preview.count, GuestFileAccess.previewBytes)
    }

    func testImageReturnsNilForNonRasterAttachment() throws {
        let tabId = UUID()
        let windowId = UUID()
        let fileId = try seed(
            Data("plain text".utf8), name: "notes.txt", tabId: tabId, windowId: windowId
        )
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }

        let outcome = access(
            GuestFileImportModule(), tabId: tabId, operation: "thumbnail", fileId: fileId
        )

        XCTAssertTrue(outcome.resolved)
        XCTAssertNil(outcome.rejected)
        XCTAssertNil(outcome.value)
    }

    func testReleaseDiscardsAttachment() throws {
        let tabId = UUID()
        let windowId = UUID()
        let fileId = try seed(Data(repeating: 3, count: 64), tabId: tabId, windowId: windowId)
        defer { GuestFileImportModule.discardCachedFiles(forTab: tabId, windowId: windowId) }
        let module = GuestFileImportModule()

        let released = access(module, tabId: tabId, operation: "release", fileId: fileId)
        XCTAssertTrue(released.resolved)
        XCTAssertNil(released.rejected)

        let read = access(module, tabId: tabId, operation: "read", fileId: fileId)
        XCTAssertEqual(read.rejected?.0, "file_access_failed")

        let again = access(module, tabId: tabId, operation: "release", fileId: fileId)
        XCTAssertTrue(again.resolved, "Releasing an already released attachment must be idempotent.")
        XCTAssertNil(again.rejected)
    }

    func testAccessFileSelectorIsExposed() {
        XCTAssertTrue(
            GuestFileImportModule().responds(
                to: NSSelectorFromString(
                    "accessFile:reloadKey:operation:fileId:offset:resolver:rejecter:"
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
        _ data: Data, name: String = "report.bin", tabId: UUID, reloadKey: Int = 7,
        windowId: UUID
    ) throws -> String {
        let files = [
            GuestImportedFile(name: name, data: data, thumbnail: nil, canPreview: false),
        ]
        let stored = try GuestFileImportModule.cache(
            files, tabId: tabId.uuidString, reloadKey: reloadKey, windowId: windowId.uuidString
        )
        return try XCTUnwrap(stored.first?["fileId"] as? String)
    }

    private func access(
        _ module: GuestFileImportModule, tabId: UUID, reloadKey: Int = 7,
        operation: String, fileId: String, offset: Int = 0
    ) -> Outcome {
        var value: Any?
        var resolved = false
        var rejection: (String?, String?)?
        let settled = expectation(description: "access \(operation)")
        module.accessFile(
            tabId.uuidString,
            reloadKey: NSNumber(value: reloadKey),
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
