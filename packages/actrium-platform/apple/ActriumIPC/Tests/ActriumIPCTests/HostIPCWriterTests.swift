import Darwin
import XCTest
@testable import ActriumIPC

@MainActor
final class HostIPCWriterTests: XCTestCase {
    func testStreamCongestionLeavesRoomForAnotherTabsLoadAndRPCReply() async throws {
        let (host, renderer) = try connectedPair()
        let gate = DispatchSemaphore(value: 0)
        defer { gate.signal(); renderer.disconnect(); host.stop() }
        try await blockWriter(host, gate: gate)
        for _ in 1..<IPCFrameLimits.maxQueuedNonRequiredFrames {
            try host.enqueueHostStreamEvent(name: "stream", tabId: "one", retainedBytes: 2) { "{}" }
        }
        XCTAssertThrowsError(try host.enqueueHostStreamEvent(name: "stream", tabId: "one", retainedBytes: 2) { "{}" })

        let reply = expectation(description: "Second tab receives its RPC response")
        let terminal = expectation(description: "First tab receives its terminal event")
        var sawLoad = false
        renderer.onHostEvent = { name, _, tab in
            if name == "stream" { XCTAssertTrue(sawLoad, "The tab load must pass queued stream frames") }
            if name == RealmServiceCall.responseEvent, tab == "two" { reply.fulfill() }
            if name == "terminal", tab == "one" { terminal.fulfill() }
        }
        renderer.onLoadContent = { request, reply in
            XCTAssertEqual(request.tabID, "two")
            sawLoad = true
            reply(true, nil)
        }
        let loadStarted = expectation(description: "Second tab attempts to enqueue its load while the writer is blocked")
        let load = Task {
            loadStarted.fulfill()
            return try await host.loadContent(type: "html", content: "hello", backgroundColor: "", tabId: "two")
        }
        await fulfillment(of: [loadStarted], timeout: 2)
        try host.sendHostEvent(name: RealmServiceCall.responseEvent, userInfoJSON: "{}", tabId: "two")
        try host.enqueueHostStreamEvent(name: "terminal", tabId: "one", retainedBytes: 2, terminal: true) { "{}" }
        gate.signal()
        let loaded = try await load.value
        XCTAssertTrue(loaded)
        await fulfillment(of: [reply, terminal], timeout: 5)
    }

    func testCoalescesPointerAndViewportUpdatesWithoutReorderingAClick() async throws {
        let (host, renderer) = try connectedPair()
        let gate = DispatchSemaphore(value: 0)
        defer { gate.signal(); renderer.disconnect(); host.stop() }
        try await blockWriter(host, gate: gate)
        let drained = expectation(description: "Renderer remains connected and drains the queue")
        var input: [Actrium_Ipc_InputEvent.EventType] = []
        var viewports: [UInt32] = []
        renderer.onInputEvent = { input.append($0.type) }
        renderer.onTabUpdateViewport = { _, _, _, requestId, _ in viewports.append(requestId) }
        renderer.onHostEvent = { name, _, _ in if name == "drained" { drained.fulfill() } }

        var event = Actrium_Ipc_InputEvent()
        event.tabID = "one"
        try host.sendInputEvent(event)
        event.type = .mouseDown
        try host.sendInputEvent(event)
        event.type = .mouseMove
        for id in 1...300 {
            try host.sendInputEvent(event)
            try host.updateViewport(tabId: "one", width: Double(id), height: 100, requestId: UInt32(id), isOverviewMode: false)
        }
        try host.sendHostEvent(name: "drained", userInfoJSON: "{}", tabId: "one")
        gate.signal()

        await fulfillment(of: [drained], timeout: 5)
        XCTAssertEqual(input, [.mouseMove, .mouseDown, .mouseMove])
        XCTAssertEqual(viewports, [300])
    }

    func testCancelledQueuedStreamDoesNotWriteAfterTheReaderRecovers() async throws {
        try await checkQueuedStreamStops(cancel: true)
    }

    func testExpiredQueuedStreamDoesNotWriteAfterTheReaderRecovers() async throws {
        try await checkQueuedStreamStops(cancel: false)
    }

    func testDiscoveryStreamKeepsProfileAndRejectsAStaleReply() async throws {
        enum StaleReply: Error { case changed }
        let (host, renderer) = try connectedPair()
        let gate = DispatchSemaphore(value: 0)
        defer { gate.signal(); renderer.disconnect(); host.stop() }
        try await blockWriter(host, gate: gate)

        let event = RealmDiscoveryRequest.responseEvent
        let delivered = expectation(description: "Renderer receives the terminal Discovery failure")
        var replies: [String] = []
        renderer.onHostEvent = { name, json, _ in
            guard name == event else { return }
            replies.append(json)
            if json == "failure" { delivered.fulfill() }
        }
        try host.enqueueHostStreamEvent(name: event, tabId: "discovery", retainedBytes: 7) { "profile" }
        let delivery = Task {
            do {
                try await host.sendHostStreamEvent(name: event, tabId: "discovery", retainedBytes: 5) {
                    throw StaleReply.changed
                }
                XCTFail("A stale reply cannot be written")
            } catch StaleReply.changed {
                try await host.sendHostStreamEvent(name: event, tabId: "discovery", retainedBytes: 7, terminal: true) {
                    "failure"
                }
            }
        }
        gate.signal()
        try await delivery.value
        await fulfillment(of: [delivered], timeout: 3)
        XCTAssertEqual(replies, ["profile", "failure"])
    }

    func testCancelledStreamReclaimsCapacityBeforeTheWriterUnblocks() async throws {
        let (host, renderer) = try connectedPair()
        let gate = DispatchSemaphore(value: 0)
        defer { gate.signal(); renderer.disconnect(); host.stop() }
        try await blockWriter(host, gate: gate)

        let started = expectation(description: "The send starts before filling the rest of the queue")
        let cancelled = expectation(description: "The queued send is cancelled")
        let send = Task {
            started.fulfill()
            do {
                try await host.sendHostStreamEvent(name: "stale", tabId: "one", retainedBytes: 2) { "{}" }
                XCTFail("The queued write should be cancelled")
            } catch is CancellationError {
                cancelled.fulfill()
            } catch {
                XCTFail("Unexpected send error: \(error)")
            }
        }
        await fulfillment(of: [started], timeout: 2)
        for _ in 2..<IPCFrameLimits.maxQueuedNonRequiredFrames {
            try host.enqueueHostStreamEvent(name: "stream", tabId: "one", retainedBytes: 2) { "{}" }
        }
        XCTAssertThrowsError(try host.enqueueHostStreamEvent(name: "new", tabId: "two", retainedBytes: 2) { "{}" })
        send.cancel()
        await fulfillment(of: [cancelled], timeout: 2)
        try host.enqueueHostStreamEvent(name: "new", tabId: "two", retainedBytes: 2) { "{}" }
        await send.value
    }

    private func checkQueuedStreamStops(cancel: Bool) async throws {
        let (host, renderer) = try connectedPair(writeTimeout: cancel ? .seconds(10) : .milliseconds(200))
        let gate = DispatchSemaphore(value: 0)
        defer { gate.signal(); renderer.disconnect(); host.stop() }
        try await blockWriter(host, gate: gate)
        let ended = expectation(description: "Queued stream settles while writer is still blocked")
        let started = expectation(description: "Stream task starts")
        let drained = expectation(description: "Writer passes the cancelled frame and delivers the next stream frame")
        renderer.onHostEvent = { name, _, _ in
            if name == "stale" { XCTFail("A cancelled or expired queued frame was written") }
            if name == "drained" { drained.fulfill() }
        }
        let send = Task {
            started.fulfill()
            defer { ended.fulfill() }
            do {
                try await host.sendHostStreamEvent(name: "stale", tabId: "one", retainedBytes: 2) { "{}" }
                XCTFail("The queued stream must stop")
            } catch is CancellationError {
                XCTAssertTrue(cancel)
            } catch IPCError.writeTimedOut {
                XCTAssertFalse(cancel)
            } catch {
                XCTFail("Unexpected send outcome: \(error)")
            }
        }
        await fulfillment(of: [started], timeout: 2)
        if cancel { send.cancel() }
        await fulfillment(of: [ended], timeout: 2)
        try host.enqueueHostStreamEvent(name: "drained", tabId: "two", retainedBytes: 2) { "{}" }
        gate.signal()
        await fulfillment(of: [drained], timeout: 5)
        await send.value
    }

    private func blockWriter(_ host: IPCConnection, gate: DispatchSemaphore) async throws {
        let entered = expectation(description: "Background writer is occupied")
        try host.enqueueHostStreamEvent(name: "blocker", tabId: "one", retainedBytes: 2) {
            entered.fulfill()
            guard gate.wait(timeout: .now() + 8) == .success else { throw IPCError.writeTimedOut }
            return "{}"
        }
        await fulfillment(of: [entered], timeout: 2)
    }

    private func connectedPair(writeTimeout: DispatchTimeInterval = .seconds(10)) throws
        -> (IPCConnection, IPCHelperConnection) {
        var descriptors: [Int32] = [-1, -1]
        guard Darwin.socketpair(AF_UNIX, SOCK_STREAM, 0, &descriptors) == 0 else {
            throw IPCError.socketCreationFailed(errno)
        }
        let host = IPCConnection(tabId: "tab", connectedSocket: descriptors[0], writeTimeout: writeTimeout)
        let renderer = IPCHelperConnection(tabId: "tab", connectedSocket: descriptors[1])
        try host.start()
        try renderer.connect()
        return (host, renderer)
    }
}
