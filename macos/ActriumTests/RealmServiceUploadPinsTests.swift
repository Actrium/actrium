import Foundation
import Testing
@testable import Actrium

struct RealmServiceUploadPinsTests {
    @Test func uploadRemembersThePeerAndOnlyAcceptsOneFile() throws {
        var uploads = RealmServiceUploadPins<String>()
        let scope = RealmServiceUploadScope()
        let id = UUID()
        let route = "example.FileService.Open"
        try uploads.reserve(id, route: route, scope: scope)
        try uploads.pin(id, peer: "actor-A")
        uploads.release(id)

        #expect(uploads.activePeer == "actor-A")
        let first = try uploads.acquire(id, scope: scope, sending: true)
        #expect(first.peer == "actor-A")
        #expect(first.route == route)
        #expect(throws: RealmServiceError.self) { try uploads.acquire(id, scope: scope, sending: false) }
        uploads.release(id)
        #expect(throws: RealmServiceError.self) { try uploads.acquire(id, scope: scope, sending: true) }
        #expect(try uploads.acquire(id, scope: scope, sending: false).peer == "actor-A")

        uploads.close(id, scope: scope)
        #expect(!uploads.isActive(id))
        #expect(uploads.activePeer == nil)
        #expect(throws: RealmServiceError.self) { try uploads.acquire(id, scope: scope, sending: false) }
    }

    @Test func expiredPinsCannotBeUsedOrBlockANewUpload() throws {
        var uploads = RealmServiceUploadPins<String>()
        let scope = RealmServiceUploadScope()
        let id = UUID()
        try uploads.reserve(id, route: "example.FileService.Open", scope: scope, now: .now - .seconds(301))
        uploads.release(id)
        #expect(uploads.activePeer == nil)
        #expect(throws: RealmServiceError.self) { try uploads.acquire(id, scope: scope, sending: true) }
        try uploads.reserve(id, route: "example.FileService.Open", scope: scope)
        try uploads.pin(id, peer: "actor-B")
        #expect(uploads.activePeer == "actor-B")
    }

    @Test func hostChunksAWholeFileInOrder() {
        let file = Data((0..<33_000).map { UInt8(truncatingIfNeeded: $0) })
        let chunks = Array(RealmServiceUploadChunks(file: file, chunkSize: 16_384))
        #expect(chunks.map(\.sequence) == [1, 2, 3])
        #expect(chunks.map { $0.payload.count } == [16_384, 16_384, 232])
        #expect(chunks.reduce(into: Data()) { $0.append($1.payload) } == file)
        #expect(Array(RealmServiceUploadChunks(file: Data(), chunkSize: 16_384)).isEmpty)
    }
}

extension RealmServiceUploadPinsTests {
    @Test func retiringRendererUnpinsUploadsAndInvalidatesInFlightWork() throws {
        let previous = RealmServiceUploadScope()
        let replacement = RealmServiceUploadScope()
        let id = UUID()
        var uploads = RealmServiceUploadPins<String>()
        try uploads.reserve(id, route: "example.FileService.Open", scope: previous)
        try uploads.pin(id, peer: "actor-A")
        uploads.release(id)

        #expect(throws: RealmServiceError.self) { try uploads.acquire(id, scope: replacement, sending: true) }
        #expect(try uploads.acquire(id, scope: previous, sending: true).peer == "actor-A")
        previous.invalidate()
        #expect(uploads.activePeer == nil)
        #expect(!uploads.isActive(id))
        #expect(throws: RealmServiceError.self) { try uploads.acquire(id, scope: previous, sending: false) }

        try uploads.reserve(id, route: "example.FileService.Open", scope: replacement)
        try uploads.pin(id, peer: "actor-B")
        uploads.close(id, scope: previous)
        #expect(uploads.activePeer == "actor-B")
    }
}
