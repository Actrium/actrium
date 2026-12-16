import Darwin
import XCTest
@testable import ActriumIPC

@MainActor
final class GuestFileExportClientTests: XCTestCase {
    func testSendsMaximumChunkWithoutBlockingAndWaitsForHostResult() async throws {
        let sockets = makeSocketPair()
        let tabId = UUID().uuidString
        let host = IPCConnection(tabId: tabId, connectedSocket: sockets[0])
        let renderer = IPCHelperConnection(tabId: tabId, connectedSocket: sockets[1])
        let client = GuestFileExportClient(connection: renderer)
        defer {
            renderer.disconnect()
            host.stop()
        }
        try renderer.connect()

        let received = expectation(description: "Host received the export")
        let completed = expectation(description: "Guest received the save result")
        let bytes = Data(repeating: 0xFF, count: GuestFileExportCall.maxBytes)
        let request = #"{"action":"write","transfer":1,"offset":0,"base64":"\#(bytes.base64EncodedString())"}"#
        let call = try GuestFileExportCall(reloadKey: 1, request: request)
        host.onHostEvent = { name, json, receivedTabId in
            XCTAssertEqual(name, GuestFileExportCall.requestEvent)
            XCTAssertEqual(receivedTabId, tabId)
            let decoded = try? JSONDecoder().decode(GuestFileExportCall.self, from: Data(json.utf8))
            XCTAssertEqual(decoded?.id, call.id)
            XCTAssertEqual(decoded?.data, bytes)
            received.fulfill()
        }
        renderer.onHostEvent = { name, json, receivedTabId in
            XCTAssertEqual(name, GuestFileExportCall.responseEvent)
            client.receive(json: json, tabId: receivedTabId)
        }

        // The frame exceeds the socket buffer. Only start the Host reader after
        // send returns, so a synchronous send cannot pass this test.
        client.send(call, tabId: tabId) { reply in
            XCTAssertEqual(reply.id, call.id)
            XCTAssertTrue(reply.saved)
            completed.fulfill()
        }
        try host.start()
        await fulfillment(of: [received], timeout: 10)

        client.send(call, tabId: tabId) { reply in
            XCTAssertEqual(reply.error, "A file export is already in progress.")
        }
        let result = try JSONEncoder().encode(GuestFileExportReply(id: call.id, saved: true))
        try host.sendHostEvent(
            name: GuestFileExportCall.responseEvent, userInfoJSON: String(decoding: result, as: UTF8.self), tabId: tabId
        )
        await fulfillment(of: [completed], timeout: 5)
    }

    func testSendFailureCompletesTheRequestAndReleasesTheTab() async throws {
        let renderer = IPCHelperConnection(tabId: "tab", connectedSocket: -1)
        let client = GuestFileExportClient(connection: renderer)
        for name in ["first.zip", "retry.zip"] {
            let completed = expectation(description: "Failed to send \(name)")
            let request = #"{"action":"finish","transfer":1,"offset":0,"name":"\#(name)"}"#
            let call = try GuestFileExportCall(reloadKey: 1, request: request)
            client.send(call, tabId: "tab") { reply in
                XCTAssertEqual(reply.id, call.id)
                XCTAssertFalse(reply.saved)
                XCTAssertEqual(reply.error, "Could not send the file to the save dialog.")
                completed.fulfill()
            }
            await fulfillment(of: [completed], timeout: 2)
        }
    }

    func testSpoolingBeyondSevenMiBRejectsReplaysAndCleansUp() throws {
        let bytes = Data(repeating: 0x7a, count: GuestFileExportCall.maxBytes)
        func part(_ offset: Int, reload: Int = 1) throws -> GuestFileExportCall {
            let json = #"{"action":"write","transfer":1,"offset":\#(offset),"base64":"\#(bytes.base64EncodedString())"}"#
            return try GuestFileExportCall(reloadKey: reload, request: json)
        }
        let url: URL
        do {
            let spool = try GuestExportSpool(part(0))
            url = spool.url
            for index in 0..<32 { try spool.append(part(index * bytes.count)) }
            XCTAssertThrowsError(try spool.append(part(0)))
            XCTAssertThrowsError(try spool.append(part(32 * bytes.count, reload: 2)))
            let finish = #"{"action":"finish","transfer":1,"offset":8388608,"name":"test.bin"}"#
            try spool.append(GuestFileExportCall(reloadKey: 1, request: finish))
            XCTAssertEqual(try Data(contentsOf: url), Data(repeating: 0x7a, count: 8388608))
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
    }

    func testFreshStartAfterRejectedWriteDoesNotMixTransfers() throws {
        func write(_ id: Int, _ offset: Int) throws -> GuestFileExportCall {
            let json = #"{"action":"write","transfer":\#(id),"offset":\#(offset),"base64":"YQ=="}"#
            return try GuestFileExportCall(reloadKey: 2, request: json)
        }
        let first = try write(1, 0)
        let stale = try GuestExportSpool(first)
        try stale.append(first)
        // A window guard rejected the next write and the abort before they reached the spool.
        XCTAssertThrowsError(try GuestExportSpool.forRequest(write(2, 1), existing: stale))
        let restart = try write(2, 0)
        let next = try GuestExportSpool.forRequest(restart, existing: stale)
        try next.append(restart)
        XCTAssertEqual(try Data(contentsOf: next.url), Data("a".utf8))
        XCTAssertFalse(next.matches(first))
        let handle = try FileHandle(forWritingTo: next.url)
        try handle.truncate(atOffset: 256 * 1024 * 1024)
        try handle.close()
        XCTAssertThrowsError(try next.append(write(2, 256 * 1024 * 1024))) { error in
            XCTAssertTrue(error is GuestExportSpool.Failure)
        }
    }

    private func makeSocketPair() -> [Int32] {
        var sockets: [Int32] = [-1, -1]
        XCTAssertEqual(Darwin.socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets), 0)
        // Bound the test if a synchronous writer fills the socket buffer.
        var timeout = timeval(tv_sec: 5, tv_usec: 0)
        XCTAssertEqual(setsockopt(sockets[1], SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size)), 0)
        return sockets
    }
}
