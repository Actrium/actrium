import Darwin
import XCTest
@testable import ActriumIPC

@MainActor
final class RendererIPCWriterTests: XCTestCase {
    func testPausedReaderReceivesLatestSnapshotPerTabAndEveryAcknowledgment() async throws {
        let (host, renderer) = try pausedConnection()
        defer { renderer.disconnect(); host.stop() }

        for generation in 1...20 {
            try renderer.sendViewportApplied(tabId: "one", requestId: UInt32(generation), width: 100, height: 100)
            try renderer.sendAccessibilityTree(snapshot(tabId: "one", generation: UInt64(generation)))
            try renderer.sendAccessibilityTree(snapshot(tabId: "two", generation: UInt64(generation)))
        }
        try renderer.sendHostEvent(name: "drained", userInfoJSON: "{}")

        var acknowledgments: [UInt32] = []
        var generations: [String: [UInt64]] = [:]
        let drained = expectation(description: "Host reads the last enqueued frame")
        host.onViewportApplied = { _, id, _, _ in acknowledgments.append(id) }
        host.onAccessibilityTree = { generations[$0.tabID, default: []].append($0.generation) }
        host.onHostEvent = { name, _, _ in
            if name == "drained" { drained.fulfill() }
        }
        try host.start()
        await fulfillment(of: [drained], timeout: 5)
        XCTAssertEqual(acknowledgments, (1...20).map(UInt32.init))
        XCTAssertEqual(generations, ["one": [20], "two": [20]])
    }

    func testQueueRejectsMoreBytesThanItsCapacityAndDisconnects() async throws {
        let (host, renderer) = try pausedConnection()
        defer { renderer.disconnect(); host.stop() }
        let disconnected = expectation(description: "renderer disconnects when a required frame cannot be enqueued")
        renderer.onDisconnected = { disconnected.fulfill() }

        let large = String(repeating: "x", count: IPCFrameLimits.maxFrameBytes / 2)
        XCTAssertThrowsError(try sendRequiredFrames(renderer, payload: large)) { error in
            guard case IPCError.sendQueueFull = error else { return XCTFail("Unexpected error: \(error)") }
        }
        await fulfillment(of: [disconnected], timeout: 3)
    }

    func testFinalSnapshotRejectedAtCapacityIsRecoveredWithoutAnotherUIChange() async throws {
        let (host, renderer) = try pausedConnection()
        defer { renderer.disconnect(); host.stop() }

        // One slot is occupied by the blocked write.
        for id in 1..<UInt32(IPCFrameLimits.maxQueuedNonRequiredFrames) {
            try renderer.sendViewportApplied(tabId: "one", requestId: id, width: 100, height: 100)
        }
        let finalTree = snapshot(tabId: "one", generation: 2)
        let recovered = expectation(description: "Host receives the final snapshot after capacity returns")
        let refresh = expectation(description: "renderer regenerates the snapshot without a UI event")
        let delivery = trackSnapshot(using: renderer, refresh: refresh) {
            self.snapshot(tabId: "one", generation: 3)
        }
        host.onAccessibilityTree = { tree in
            XCTAssertEqual(tree.tabID, finalTree.tabID)
            XCTAssertEqual(tree.generation, 3)
            recovered.fulfill()
        }
        try renderer.sendAccessibilityTree(finalTree, delivery: delivery)
        try host.start()
        await fulfillment(of: [refresh, recovered], timeout: 3)
    }

    func testRequiredFramesEvictQueuedSnapshotWhenFrameSlotsFill() async throws {
        let (host, renderer) = try pausedConnection()
        defer { renderer.disconnect(); host.stop() }
        let finalTree = snapshot(tabId: "one", generation: 1)
        let refresh = expectation(description: "renderer regenerates the evicted snapshot")
        let delivery = trackSnapshot(using: renderer, refresh: refresh) {
            self.snapshot(tabId: "one", generation: 2)
        }
        try renderer.sendAccessibilityTree(finalTree, delivery: delivery)

        // One slot is still occupied by the blocked write.
        let ids = (1..<IPCFrameLimits.maxQueuedRendererFrames).map(UInt32.init)
        for id in ids {
            try renderer.sendViewportApplied(tabId: "one", requestId: id, width: 100, height: 100)
        }

        var received: [UInt32] = []
        let drained = expectation(description: "Host receives the last required frame")
        host.onViewportApplied = { _, id, _, _ in
            received.append(id)
            if id == ids.last { drained.fulfill() }
        }
        let recovered = expectation(description: "Host receives the evicted snapshot after required frames")
        host.onAccessibilityTree = { tree in
            XCTAssertEqual(received, ids)
            XCTAssertEqual(tree.tabID, finalTree.tabID)
            XCTAssertEqual(tree.generation, 2)
            recovered.fulfill()
        }
        try host.start()
        await fulfillment(of: [drained, refresh, recovered], timeout: 5)
        XCTAssertEqual(received, ids)
    }

    func testStorageAdmissionFailsDefinitivelyWhileRequiredFramesUseReservedSpace() async throws {
        let (host, renderer) = try pausedConnection()
        defer { renderer.disconnect(); host.stop() }
        let large = String(repeating: "x", count: 3 * IPCFrameLimits.maxFrameBytes / 4)
        for _ in 0..<3 {
            try renderer.sendHostEvent(name: "required", userInfoJSON: large)
        }

        let client = GuestLocalStorageClient(connection: renderer)
        let rejected = expectation(description: "the unsent request is rejected before its deadline")
        let call = GuestLocalStorageCall(
            id: UUID(), documentId: UUID(), operation: .getItem, key: "history", value: nil
        )
        client.send(call, tabId: "one") { reply in
            XCTAssertEqual(reply.error, "Too many pending local storage operations.")
            rejected.fulfill()
        }
        try renderer.sendViewportApplied(tabId: "one", requestId: 42, width: 100, height: 100)
        await fulfillment(of: [rejected], timeout: 1)
    }

    func testRealmStreamTimesOutWhileReaderIsPausedAndNeverWritesExpiredRequest() async throws {
        let (host, renderer) = try pausedConnection()
        defer { renderer.disconnect(); host.stop() }
        let client = RealmServiceClient(connection: renderer)
        let call = streamCall(sequence: 1, timeoutMs: 50)
        let timedOut = expectation(description: "The blocked stream request times out")
        let responsive = expectation(description: "The main actor still processes work")
        client.send(call, tabId: "one") { reply in
            XCTAssertEqual(reply.id, call.id)
            XCTAssertEqual(reply.failure?.code, "realm_service_timeout")
            timedOut.fulfill()
        }
        DispatchQueue.main.async { responsive.fulfill() }
        await fulfillment(of: [responsive, timedOut], timeout: 1)

        let drained = expectation(description: "Host receives a frame queued after the expired request")
        host.onHostEvent = { name, _, _ in
            XCTAssertNotEqual(name, RealmServiceCall.requestEvent)
            if name == "drained" { drained.fulfill() }
        }
        try renderer.sendHostEvent(name: "drained", userInfoJSON: "{}")
        try host.start()
        await fulfillment(of: [drained], timeout: 3)
    }

    func testRealmStreamTimeoutAfterIPCWriteReportsUncertainDelivery() async throws {
        let (host, renderer) = try pausedRenderer()
        defer { renderer.disconnect(); host.stop() }
        try renderer.connect()
        let client = RealmServiceClient(connection: renderer)
        let received = expectation(description: "Host receives the send and its deadline")
        let timedOut = expectation(description: "Renderer reports uncertain delivery without a Host reply")
        let call = RealmServiceCall(id: UUID(), route: "echo", payload: Data([1]), timeoutMs: 500,
                                    streamChunk: .init(id: "reply", sequence: 1))
        host.onHostEvent = { name, json, _ in
            guard name == RealmServiceCall.requestEvent else { return }
            let request = try? JSONDecoder().decode(RealmServiceCall.self, from: Data(json.utf8))
            XCTAssertEqual(request?.id, call.id)
            XCTAssertNotNil(request?.streamDeadlineUptimeNanoseconds)
            received.fulfill()
        }
        client.send(call, tabId: "one") { reply in
            XCTAssertEqual(reply.failure?.code, "delivery_uncertain")
            timedOut.fulfill()
        }
        await fulfillment(of: [received, timedOut], timeout: 3, enforceOrder: true)
    }

    func testRealmStreamSendsFullChunksInOrderWhenReaderResumes() async throws {
        let (host, renderer) = try pausedConnection(blockerBytes: 256 * 1024)
        defer { renderer.disconnect(); host.stop() }
        let client = RealmServiceClient(connection: renderer)
        let first = streamCall(sequence: 1, timeoutMs: 30_000)
        let second = streamCall(sequence: 2, timeoutMs: 30_000)
        let delivered = expectation(description: "Both calls get a reply")
        delivered.expectedFulfillmentCount = 2
        for call in [first, second] {
            client.send(call, tabId: "one") { reply in
                XCTAssertEqual(reply.id, call.id)
                XCTAssertEqual(reply.payload, Data())
                delivered.fulfill()
            }
        }
        let overflow = streamCall(sequence: 3, timeoutMs: 15_000)
        let rejected = expectation(description: "The full queue rejects the next chunk")
        client.send(overflow, tabId: "one") { reply in
            XCTAssertEqual(reply.id, overflow.id)
            XCTAssertEqual(reply.failure?.code, "realm_service_busy")
            rejected.fulfill()
        }
        await fulfillment(of: [rejected], timeout: 1)
        var sequences: [UInt64] = []
        renderer.onHostEvent = { _, json, tabId in client.receive(json: json, tabId: tabId) }
        host.onHostEvent = { name, json, tabId in
            guard name == RealmServiceCall.requestEvent else { return }
            do {
                let call = try JSONDecoder().decode(RealmServiceCall.self, from: Data(json.utf8))
                sequences.append(try XCTUnwrap(call.streamChunk).sequence)
                XCTAssertEqual(call.payloadBase64, first.payloadBase64)
                let reply = RealmServiceReply(id: call.id, payload: Data())
                let data = try JSONEncoder().encode(reply)
                try host.sendHostEvent(
                    name: RealmServiceCall.responseEvent, userInfoJSON: String(decoding: data, as: UTF8.self),
                    tabId: tabId
                )
            } catch {
                XCTFail("Failed to echo the stream call: \(error)")
            }
        }
        try host.start()
        await fulfillment(of: [delivered], timeout: 31)
        XCTAssertEqual(sequences, [1, 2])
    }

    func testPausedRendererKeepsHostResponsiveAndDeliversRepliesThenControlFrame() async throws {
        let (host, renderer) = try pausedRenderer()
        defer { renderer.disconnect(); host.stop() }
        let subscription = UUID()
        let payload = Data(repeating: 0xFF, count: RealmServiceCall.maxStreamChunkBytes)
        let responsive = expectation(description: "Host runs another main-actor task")
        let drained = expectation(description: "Renderer receives the final control frame")
        var sequences: [UInt64] = []
        renderer.onHostEvent = { name, json, _ in
            if name == "drained" {
                drained.fulfill()
            } else if name == RealmServiceEventSubscription.eventEvent {
                do {
                    let reply = try JSONDecoder().decode(RealmServiceEvent.self, from: Data(json.utf8))
                    XCTAssertEqual(reply.payload, payload)
                    XCTAssertEqual(reply.subscriptionId, subscription)
                    sequences.append(try XCTUnwrap(reply.sequence))
                } catch {
                    XCTFail("Failed to decode the stream reply: \(error)")
                }
            }
        }
        for sequence in 1...2 {
            try host.enqueueRealmServiceEvent(
                RealmServiceEvent(subscriptionId: subscription, event: "reply", payload: payload, sequence: UInt64(sequence)),
                tabId: "one"
            ) { error in XCTAssertNil(error) }
        }
        try host.sendHostEvent(name: "drained", userInfoJSON: "{}", tabId: "one")
        DispatchQueue.main.async { responsive.fulfill() }
        await fulfillment(of: [responsive], timeout: 1)
        try renderer.connect()
        await fulfillment(of: [drained], timeout: 30)
        XCTAssertEqual(sequences, [1, 2])
    }

    func testRendererReadsAheadOnlyOneFrameWhileItsMainActorIsBusy() async throws {
        var descriptors: [Int32] = [-1, -1]
        guard Darwin.socketpair(AF_UNIX, SOCK_STREAM, 0, &descriptors) == 0 else {
            throw IPCError.socketCreationFailed(errno)
        }
        let host = IPCServer(connectedSocket: descriptors[0])
        let renderer = IPCClient(connectedSocket: descriptors[1])
        defer { renderer.disconnect(); host.stop() }
        var sendBuffer: Int32 = 32 * 1024
        guard setsockopt(descriptors[0], SOL_SOCKET, SO_SNDBUF, &sendBuffer, socklen_t(MemoryLayout<Int32>.size)) == 0 else {
            throw IPCError.socketCreationFailed(errno)
        }
        let secondWritten = DispatchSemaphore(value: 0)
        let thirdStarted = DispatchSemaphore(value: 0)
        let thirdWritten = DispatchSemaphore(value: 0)
        let received = expectation(description: "Renderer receives all frames in order")
        let first = Data([1])
        let second = Data(repeating: 2, count: 1024 * 1024)
        let third = Data(repeating: 3, count: 1024 * 1024)
        var incoming: [UInt8] = []
        renderer.onMessage = { data in
            incoming.append(data[0])
            if data == first {
                XCTAssertEqual(secondWritten.wait(timeout: .now() + .seconds(2)), .success)
                XCTAssertEqual(thirdStarted.wait(timeout: .now() + .seconds(2)), .success)
                XCTAssertEqual(thirdWritten.wait(timeout: .now() + .milliseconds(300)), .timedOut)
            } else if data == third {
                received.fulfill()
            }
        }

        try host.start()
        try host.send(first)
        try host.enqueueSend(bytes: second.count, policy: .required, { second }) { error in
            XCTAssertNil(error)
            secondWritten.signal()
        }
        try host.enqueueSend(bytes: third.count, policy: .required, {
            thirdStarted.signal()
            return third
        }) { error in
            XCTAssertNil(error)
            thirdWritten.signal()
        }
        try renderer.connect()
        await fulfillment(of: [received], timeout: 5)
        XCTAssertEqual(incoming, [1, 2, 3])
    }

    func testCongestedRequestsLeaveCapacityForTerminalStreamEvents() async throws {
        let (host, renderer) = try pausedRenderer()
        defer { renderer.disconnect(); host.stop() }
        try host.sendHostEvent(name: "blocker", userInfoJSON: String(repeating: "x", count: 512 * 1024), tabId: "one")
        for _ in 1..<IPCFrameLimits.maxQueuedRendererFrames {
            try host.sendHostEvent(name: "control", userInfoJSON: "{}", tabId: "one")
        }
        do {
            _ = try await host.executeJS("1 + 1")
            XCTFail("Expected request admission to fail")
        } catch IPCError.sendQueueFull {
            // No frame was written, so the renderer remains usable.
        }
        XCTAssertThrowsError(try host.sendRealmServiceReply(.init(id: UUID(), payload: Data()), tabId: "one")) { error in
            guard case IPCError.sendQueueFull = error else { return XCTFail("Unexpected error: \(error)") }
        }
        let terminal = expectation(description: "Terminal frame survives control queue saturation")
        renderer.onHostEvent = { name, _, _ in
            if name == RealmServiceEventSubscription.eventEvent { terminal.fulfill() }
        }
        let failure = RealmServiceFailure(code: "delivery_failed", message: "Reply failed")
        try host.enqueueRealmServiceEvent(.init(subscriptionId: UUID(), event: "reply", payload: Data(),
                                                sequence: 1, failure: failure), tabId: "one") { XCTAssertNil($0) }
        try renderer.connect()
        await fulfillment(of: [terminal], timeout: 5)
    }

    func testOversizedReplyReportsItsErrorAndLeavesOtherHostFramesUsable() async throws {
        let (host, renderer) = try pausedRenderer()
        defer { renderer.disconnect(); host.stop() }
        let received = expectation(description: "The next valid frame is delivered")
        let event = RealmServiceEvent(
            subscriptionId: UUID(), event: "reply", payload: Data(count: RealmServiceCall.maxStreamChunkBytes + 1),
            sequence: 1
        )
        renderer.onHostEvent = { name, _, _ in
            guard name == "ok" else { return XCTFail("Unexpected renderer event: \(name)") }
            received.fulfill()
        }
        XCTAssertThrowsError(try host.enqueueRealmServiceEvent(event, tabId: "one") { _ in }) { error in
            guard case IPCError.frameTooLarge = error else { return XCTFail("Unexpected error: \(error)") }
        }
        try host.sendHostEvent(name: "ok", userInfoJSON: "{}", tabId: "one")
        try renderer.connect()
        await fulfillment(of: [received], timeout: 3)
    }

    func testPermanentlyPausedRendererTimesOutAndRetiresTheSocket() async throws {
        let (host, renderer) = try pausedRenderer(writeTimeout: .milliseconds(200))
        defer { renderer.disconnect(); host.stop() }
        let disconnected = expectation(description: "The Host retires the stalled renderer socket")
        let settled = expectation(description: "The awaited reply send finishes with a timeout")
        host.onDisconnected = { disconnected.fulfill() }
        let event = RealmServiceEvent(
            subscriptionId: UUID(), event: "reply", payload: Data(count: 1024 * 1024), sequence: 1
        )
        let delivery = Task {
            defer { settled.fulfill() }
            do {
                try await host.sendRealmServiceEvent(event, tabId: "one")
                XCTFail("A permanently paused reader cannot receive the complete reply")
            } catch IPCError.writeTimedOut {
                // The renderer never starts reading.
            } catch {
                XCTFail("Expected a write timeout, got \(error)")
            }
        }
        await fulfillment(of: [disconnected, settled], timeout: 3)
        XCTAssertThrowsError(try host.sendHostEvent(name: "control", userInfoJSON: "{}", tabId: "one"))
        host.stop()
        await delivery.value
    }

    func testOneTabCannotExhaustRealmServicePendingCallsForAnotherTab() async throws {
        let (host, renderer) = try pausedRenderer()
        defer { renderer.disconnect(); host.stop() }
        try renderer.connect()
        let client = RealmServiceClient(connection: renderer)
        renderer.onHostEvent = { _, json, tabId in client.receive(json: json, tabId: tabId) }
        let admitted = expectation(description: "Second tab receives an independent RPC result")
        host.onHostEvent = { name, json, tabId in
            guard name == RealmServiceCall.requestEvent, tabId == "two" else { return }
            do {
                let request = try JSONDecoder().decode(RealmServiceCall.self, from: Data(json.utf8))
                let reply = RealmServiceReply(id: request.id, payload: Data())
                try host.sendHostEvent(
                    name: RealmServiceCall.responseEvent,
                    userInfoJSON: String(decoding: JSONEncoder().encode(reply), as: UTF8.self),
                    tabId: tabId
                )
            } catch {
                XCTFail("Could not send the second tab's reply: \(error)")
            }
        }
        for _ in 0..<32 {
            client.send(RealmServiceCall(id: UUID(), route: "echo", payload: Data(), timeoutMs: 10_000), tabId: "one") { _ in }
        }
        let rejected = expectation(description: "The first tab hits its own limit")
        client.send(RealmServiceCall(id: UUID(), route: "echo", payload: Data(), timeoutMs: 10_000), tabId: "one") {
            XCTAssertEqual($0.failure?.code, "realm_service_busy")
            rejected.fulfill()
        }
        client.send(RealmServiceCall(id: UUID(), route: "echo", payload: Data(), timeoutMs: 10_000), tabId: "two") {
            XCTAssertEqual($0.payload, Data())
            admitted.fulfill()
        }
        await fulfillment(of: [rejected, admitted], timeout: 3)
        client.close(tabId: "one")
    }

    private func pausedRenderer(writeTimeout: DispatchTimeInterval = .seconds(10)) throws
        -> (IPCConnection, IPCHelperConnection) {
        var descriptors: [Int32] = [-1, -1]
        guard Darwin.socketpair(AF_UNIX, SOCK_STREAM, 0, &descriptors) == 0 else {
            throw IPCError.socketCreationFailed(errno)
        }
        let host = IPCConnection(tabId: "tab", connectedSocket: descriptors[0], writeTimeout: writeTimeout)
        let renderer = IPCHelperConnection(tabId: "tab", connectedSocket: descriptors[1])
        var bytes: Int32 = 128 * 1024
        guard setsockopt(descriptors[0], SOL_SOCKET, SO_SNDBUF, &bytes, socklen_t(MemoryLayout.size(ofValue: bytes))) == 0 else {
            throw IPCError.socketCreationFailed(errno)
        }
        try host.start()
        return (host, renderer)
    }

    private func streamCall(sequence: UInt64, timeoutMs: Int) -> RealmServiceCall {
        RealmServiceCall(
            id: UUID(), route: "example.Service.Upload",
            payload: Data(repeating: 0xFF, count: RealmServiceCall.maxStreamChunkBytes),
            timeoutMs: timeoutMs, streamChunk: .init(id: "stream", sequence: sequence)
        )
    }

    private func sendRequiredFrames(_ renderer: IPCHelperConnection, payload: String) throws {
        for _ in 0..<8 {
            try renderer.sendHostEvent(name: "required", userInfoJSON: payload)
        }
    }

    private func trackSnapshot(
        using renderer: IPCHelperConnection, refresh: XCTestExpectation,
        makeSnapshot: @escaping () -> Actrium_Ipc_AccessibilityTree
    ) -> AccessibilitySnapshotDelivery {
        let delivery = AccessibilitySnapshotDelivery()
        renderer.onAccessibilitySnapshotRefresh = { [weak renderer] in
            guard delivery.takeRefreshRequest() else { return }
            do {
                try renderer?.sendAccessibilityTree(makeSnapshot(), delivery: delivery)
                refresh.fulfill()
            } catch {
                XCTFail("Snapshot refresh failed: \(error)")
            }
        }
        return delivery
    }

    private func snapshot(tabId: String, generation: UInt64) -> Actrium_Ipc_AccessibilityTree {
        var tree = Actrium_Ipc_AccessibilityTree()
        tree.tabID = tabId
        tree.generation = generation
        return tree
    }

    private func pausedConnection(blockerBytes: Int = 512 * 1024) throws -> (IPCConnection, IPCHelperConnection) {
        var descriptors: [Int32] = [-1, -1]
        guard Darwin.socketpair(AF_UNIX, SOCK_STREAM, 0, &descriptors) == 0 else {
            throw IPCError.socketCreationFailed(errno)
        }
        let host = IPCConnection(tabId: "tab", connectedSocket: descriptors[0])
        let renderer = IPCHelperConnection(tabId: "tab", connectedSocket: descriptors[1])
        var bytes: Int32 = 128 * 1024
        guard setsockopt(descriptors[1], SOL_SOCKET, SO_SNDBUF, &bytes, socklen_t(MemoryLayout.size(ofValue: bytes))) == 0 else {
            throw IPCError.socketCreationFailed(errno)
        }
        try renderer.connect()
        // Fill the send buffer so subsequent frames stay queued until the Host starts.
        let blocker = String(repeating: "x", count: blockerBytes)
        try renderer.sendHostEvent(name: "blocker", userInfoJSON: blocker)
        return (host, renderer)
    }
}
