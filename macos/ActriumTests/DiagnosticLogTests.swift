import Foundation
import XCTest
@testable import Actrium

final class DiagnosticLogTests: XCTestCase {
    func testPrivateErrorReportAndRetention() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let log = DiagnosticLog(directory: directory, limit: 1400)
        let old = Date().addingTimeInterval(-8 * 86400)
        log.record(code: "expired", message: "expired", address: "", date: old)
        log.receive(#"{"errorId":"SVC_001_A3F82B91","source":"keel-host","code":"connection_failed","tabUrl":"actr://chat.example?token=secret","message":"Socket closed. Authorization: Bearer secret"}"#)
        let result = try log.snapshot()
        let text = String(decoding: result, as: UTF8.self)
        XCTAssertFalse(text.contains("secret"))
        XCTAssertFalse(text.contains("expired"))
        XCTAssertTrue(text.contains("Socket closed"))
        XCTAssertTrue(text.contains("SVC_001_A3F82B91"))
        for _ in 0..<10 {
            log.record(code: "GUEST_START_FAILED", message: "unavailable", address: "file:///Users/private/foo.actr")
        }
        let bounded = try log.snapshot()
        XCTAssertLessThanOrEqual(bounded.count, 1400)
        XCTAssertFalse(bounded.isEmpty)
        XCTAssertFalse(String(decoding: bounded, as: UTF8.self).contains("/Users"))
        for line in bounded.split(separator: 10) {
            let item = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(line)) as? [String: String])
            XCTAssertEqual(item["platform"], "macOS")
            XCTAssertNotNil(item["osVersion"])
            XCTAssertNotNil(item["appVersion"])
        }
    }
}
