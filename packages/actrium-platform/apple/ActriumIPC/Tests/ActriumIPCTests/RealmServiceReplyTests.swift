import Foundation
import XCTest
@testable import ActriumIPC

final class RealmServiceReplyTests: XCTestCase {
    func testFailurePreservesUpstreamCodeAndDetailsAcrossIPC() throws {
        let id = UUID()
        let failure = RealmServiceFailure(
            code: "delivery_uncertain",
            message: "Delivery uncertain for op-1: offline",
            details: ["operationId": "op-1", "cause": "offline"]
        )
        let reply = RealmServiceReply(id: id, failure: failure)
        let decoded = try JSONDecoder().decode(RealmServiceReply.self, from: JSONEncoder().encode(reply))

        XCTAssertEqual(decoded.id, id)
        XCTAssertEqual(decoded.error, failure.message)
        XCTAssertEqual(decoded.failure?.code, failure.code)
        XCTAssertEqual(decoded.failure?.details, failure.details)
    }

    func testDecodesLegacyMessageWithoutStructuredFailure() throws {
        let id = UUID()
        let json = Data(#"{"id":"\#(id.uuidString)","error":"offline"}"#.utf8)
        let decoded = try JSONDecoder().decode(RealmServiceReply.self, from: json)

        XCTAssertEqual(decoded.id, id)
        XCTAssertEqual(decoded.error, "offline")
        XCTAssertNil(decoded.failure)
    }

    func testPreservesNativeErrorDomainAndCustomDetails() {
        let source = NSError(
            domain: "TestTransport", code: 73,
            userInfo: [NSLocalizedDescriptionKey: "offline", "operationId": "op-1"]
        )
        let failure = RealmServiceFailure(error: source)

        XCTAssertEqual(failure.code, "73")
        XCTAssertEqual(failure.message, "offline")
        XCTAssertEqual(failure.domain, "TestTransport")
        XCTAssertEqual(failure.details?["operationId"], "op-1")
    }
}

extension RealmServiceReplyTests {
    func testAnUploadWithWorstCaseBase64FitsTheIPCFrame() throws {
        let id = UUID()
        let file = Data(repeating: 0xff, count: GuestFileImportCall.maxBytes)
        let call = RealmServiceCall(
            id: UUID(), route: "", payload: file, timeoutMs: 120_000,
            upload: .init(action: .send, reloadKey: 3, id: id, streamId: "upload", chunkSize: 16_384)
        )
        let encoded = try call.encodedForIPC()
        XCTAssertLessThan(encoded.count, IPCFrameLimits.maxFrameBytes)
        let decoded = try JSONDecoder().decode(RealmServiceCall.self, from: encoded)
        XCTAssertEqual(decoded.upload?.id, id)
        XCTAssertEqual(decoded.upload?.reloadKey, 3)
        XCTAssertEqual(decoded.payload, file)
    }
}
