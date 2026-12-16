import XCTest
@testable import Actrium

/// Covers the iOS upload pin table and the cached-file snapshot used by the
/// in-process Service upload path.
final class RealmServiceUploadTests: XCTestCase {
    func testUploadPinsTrackOneSendPerSession() throws {
        let scope = RealmServiceUploadScope()
        var uploads = RealmServiceUploadPins<String>()
        let id = UUID()
        let route = "example.FileService.Open"
        try uploads.reserve(id, route: route, scope: scope)
        try uploads.pin(id, peer: "actr-A")
        uploads.release(id)

        let first = try uploads.acquire(id, scope: scope, sending: true)
        XCTAssertEqual(first.peer, "actr-A")
        XCTAssertEqual(first.route, route)
        // A partial send cannot be retried on the same upload stream.
        XCTAssertThrowsError(try uploads.acquire(id, scope: scope, sending: false))
        uploads.release(id)
        XCTAssertThrowsError(try uploads.acquire(id, scope: scope, sending: true))
        XCTAssertEqual(try uploads.acquire(id, scope: scope, sending: false).peer, "actr-A")

        uploads.close(id, scope: scope)
        XCTAssertFalse(uploads.isActive(id))
        XCTAssertThrowsError(try uploads.acquire(id, scope: scope, sending: false))
    }

    func testUploadScopeInvalidationReleasesPins() throws {
        let scope = RealmServiceUploadScope()
        var uploads = RealmServiceUploadPins<String>()
        let id = UUID()
        try uploads.reserve(id, route: "example.FileService.Open", scope: scope)
        try uploads.pin(id, peer: "actr-A")
        uploads.release(id)
        XCTAssertTrue(scope.hasActiveUploads)

        scope.invalidate()
        XCTAssertFalse(scope.hasActiveUploads)
        XCTAssertFalse(uploads.isActive(id))
        XCTAssertThrowsError(try uploads.acquire(id, scope: scope, sending: false))
    }

    func testRetiringOnePeerLeavesUnrelatedUploads() throws {
        let scope = RealmServiceUploadScope()
        var uploads = RealmServiceUploadPins<String>()
        let first = UUID()
        let second = UUID()
        for (id, peer) in [(first, "actr-A"), (second, "actr-B")] {
            try uploads.reserve(id, route: "example.FileService.Open", scope: scope)
            try uploads.pin(id, peer: peer)
            uploads.release(id)
        }

        uploads.invalidate { $0 == "actr-A" }

        XCTAssertFalse(uploads.isActive(first))
        XCTAssertEqual(try uploads.acquire(second, scope: scope, sending: true).peer, "actr-B")
    }

    func testClosingAnOpeningUploadPreventsTheLatePin() throws {
        let scope = RealmServiceUploadScope()
        var uploads = RealmServiceUploadPins<String>()
        let id = UUID()
        try uploads.reserve(id, route: "example.FileService.Open", scope: scope)
        uploads.close(id, scope: scope)

        XCTAssertThrowsError(try uploads.pin(id, peer: "actr-A"))
        uploads.release(id)
        XCTAssertFalse(uploads.isActive(id))
    }

    func testChunkRangesCoverTheFileInOrder() {
        let ranges = Array(RealmServiceUploadChunks.ranges(end: 33_000, chunkSize: 16_384))
        XCTAssertEqual(ranges.map(\.0), [1, 2, 3])
        XCTAssertEqual(ranges.map(\.1.count), [16_384, 16_384, 232])
        XCTAssertEqual(ranges.first?.1.lowerBound, 0)
        XCTAssertEqual(ranges.last?.1.upperBound, 33_000)
        XCTAssertTrue(Array(RealmServiceUploadChunks.ranges(end: 0, chunkSize: 16_384)).isEmpty)
    }

    @MainActor
    func testUploadSnapshotMatchesTabAndReloadKeyIgnoringWindow() throws {
        let tabId = UUID().uuidString
        let otherWindow = UUID().uuidString
        let payload = Data((0..<40).map { UInt8($0) })
        let stored = try GuestFileImportModule.cache(
            [GuestImportedFile(name: "note.txt", data: payload, thumbnail: nil, canPreview: false)],
            tabId: tabId, reloadKey: 7, windowId: otherWindow
        )
        defer {
            GuestFileImportModule.discardCachedFiles(
                forTab: UUID(uuidString: tabId)!, windowId: UUID(uuidString: otherWindow)!
            )
        }
        let fileIdString = try XCTUnwrap(stored.first?["fileId"] as? String)
        let fileId = try XCTUnwrap(UUID(uuidString: fileIdString))

        // Uploads carry no window ID; the snapshot must still resolve a file
        // picked by a windowed tab.
        let snapshot = try GuestFileImportModule.uploadSnapshot(
            fileId: fileId, tabId: tabId, reloadKey: 7
        )
        XCTAssertEqual(snapshot.fileId, fileId)
        XCTAssertEqual(snapshot.size, payload.count)
        XCTAssertEqual(try snapshot.read(offset: 10, count: 8), payload.subdata(in: 10..<18))

        XCTAssertThrowsError(
            try GuestFileImportModule.uploadSnapshot(fileId: fileId, tabId: tabId, reloadKey: 8)
        )
        XCTAssertThrowsError(
            try GuestFileImportModule.uploadSnapshot(fileId: fileId, tabId: UUID().uuidString, reloadKey: 7)
        )
        XCTAssertThrowsError(try snapshot.read(offset: 35, count: 8))
        XCTAssertThrowsError(try snapshot.read(offset: -1, count: 1))
    }
}
