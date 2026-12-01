import ActriumIPC
import Foundation
import SwiftProtobuf
import Testing
@testable import Actrium

@MainActor
struct RealmServiceLegacyUploadsTests {
    @Test func keepsThePreparingPeerThroughPendingFinish() throws {
        var uploads = RealmServiceLegacyUploads<String>()
        var discoveredPeer = "service-A"
        try uploads.reserveBegin()
        try uploads.register(ack("upload-id"), peer: discoveredPeer)
        uploads.finishBegin()

        discoveredPeer = "service-B"
        #expect(uploads.peer(for: "upload-id") == "service-A")
        #expect(uploads.peer(for: "upload-id") != discoveredPeer)

        var pending = ResponsesUploadRouting_FinishResult()
        pending.error = Data([1])
        try uploads.finish("upload-id", response: pending.serializedData())
        #expect(uploads.peer(for: "upload-id") == "service-A")

        var finished = ResponsesUploadRouting_FinishResult()
        finished.fileID = "file-id"
        try uploads.finish("upload-id", response: finished.serializedData())
        #expect(uploads.peer(for: "upload-id") == nil)
    }

    @Test func completedUploadStillRoutesFinishRetryToItsPreparingPeer() throws {
        var uploads = RealmServiceLegacyUploads<String>()
        let started = ContinuousClock.now
        try uploads.register(ack("upload-id"), peer: "service-A", now: started)
        var finished = ResponsesUploadRouting_FinishResult()
        finished.fileID = "file-id"
        try uploads.finish("upload-id", response: finished.serializedData(), now: started)

        #expect(uploads.peer(for: "upload-id", now: started) == nil)
        #expect(uploads.peer(for: "upload-id", includeCompleted: true, now: started) == "service-A")
        uploads.cancel("upload-id")
        #expect(uploads.peer(for: "upload-id", includeCompleted: true, now: started + .seconds(1)) == "service-A")
        #expect(uploads.peer(for: "upload-id", includeCompleted: true, now: started + .seconds(300)) == nil)
    }

    @Test func rejectsAReplacementWithTheSameIdAndClearsOnCancel() throws {
        var uploads = RealmServiceLegacyUploads<String>()
        let response = try ack("upload-id")
        try uploads.register(response, peer: "service-A")
        #expect(throws: RealmServiceError.self) {
            try uploads.register(response, peer: "service-B")
        }
        #expect(uploads.peer(for: "upload-id") == "service-A")
        uploads.cancel("upload-id")
        #expect(uploads.peer(for: "upload-id") == nil)
    }

    @Test func expiresIdlePinsWithoutBreakingAnActiveUpload() throws {
        var uploads = RealmServiceLegacyUploads<String>()
        let started = ContinuousClock.now
        try uploads.register(ack("upload-id"), peer: "service-A", now: started)
        #expect(uploads.peer(for: "upload-id", now: started + .seconds(299)) == "service-A")
        #expect(uploads.peer(for: "upload-id", now: started + .seconds(598)) == "service-A")
        #expect(uploads.peer(for: "upload-id", now: started + .seconds(898)) == nil)
    }

    private func ack(_ id: String) throws -> Data {
        var stream = ResponsesUploadRouting_UploadStream()
        stream.streamID = id
        var begin = ResponsesUploadRouting_BeginResult()
        begin.stream = stream
        return try begin.serializedData()
    }
}
