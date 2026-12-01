import Foundation
import SwiftProtobuf
import XCTest
@testable import ActriumIPC

final class PromptStreamProjectionTests: XCTestCase {
    func testPromptReadsStreamIDFromFullRequest() throws {
        // question_id, text, text_response_stream_id and supports_follow_up.
        let request = Data([
            0x0a, 0x02, 0x71, 0x31,
            0x1a, 0x03, 0x68, 0x65, 0x79,
            0x3a, 0x02, 0x72, 0x31,
            0x50, 0x01,
        ])
        let projection = try Ask_PromptStreamRequest(serializedBytes: request)
        XCTAssertEqual(projection.textResponseStreamID, "r1")
    }

    func testResumeReadsEachStreamIDAndIgnoresCursor() throws {
        // question_id and two cursor messages, the first with next_payload_id.
        let request = Data([
            0x0a, 0x02, 0x71, 0x31,
            0x1a, 0x06, 0x0a, 0x02, 0x72, 0x31, 0x10, 0x03,
            0x1a, 0x04, 0x0a, 0x02, 0x72, 0x32,
        ])
        let projection = try Ask_PromptStreamResume(serializedBytes: request)
        XCTAssertEqual(projection.streams.map(\.streamID), ["r1", "r2"])
    }

    func testMalformedStreamIDFailsToDecode() {
        let truncated = Data([0x3a, 0x03, 0x72])
        XCTAssertThrowsError(try Ask_PromptStreamRequest(serializedBytes: truncated))
    }
}
