import ActrBindings
import ActriumCore
import XCTest
@testable import Actrium

private final class StubRealmServiceBinding: RealmServiceTopologyControlling, @unchecked Sendable {
    let id = UUID()
    let topologyAllowed: Bool
    private let response: Data
    private(set) var activeEdges: String?

    init(response: String, topologyAllowed: Bool = true) {
        self.response = Data(response.utf8)
        self.topologyAllowed = topologyAllowed
    }

    func call(_ request: RealmServiceCall) async throws -> Data { response }
    func subscribe(events: [String], generation: UInt64) async throws {}
    func suspendEvents(ifGeneration generation: UInt64) async {}
    func stop() async {}

    func setActiveTopology(edgesJson: String) throws -> Bool {
        let changed = activeEdges != edgesJson
        activeEdges = edgesJson
        return changed
    }
}

final class RealmServiceBindingsTests: XCTestCase {
    private func call() -> RealmServiceCall {
        RealmServiceCall(route: "route", payload: Data(), timeoutMs: 1_000)
    }

    @MainActor
    func testRestoredTabBindingsStayScopedToTheirWindow() async throws {
        let registry = RealmServiceBindings()
        let tabId = UUID()
        let firstWindow = UUID()
        let secondWindow = UUID()
        let first = StubRealmServiceBinding(response: "first")
        let second = StubRealmServiceBinding(response: "second")

        registry.attach(first, to: tabId, windowId: firstWindow)
        registry.attach(second, to: tabId, windowId: secondWindow)

        let firstResponse = try await registry.call(call(), tabId: tabId, windowId: firstWindow)
        let secondResponse = try await registry.call(call(), tabId: tabId, windowId: secondWindow)
        XCTAssertEqual(String(data: firstResponse, encoding: .utf8), "first")
        XCTAssertEqual(String(data: secondResponse, encoding: .utf8), "second")
    }

    @MainActor
    func testClosingOneWindowKeepsTheOtherWindowBinding() async throws {
        let registry = RealmServiceBindings()
        let tabId = UUID()
        let firstWindow = UUID()
        let secondWindow = UUID()
        registry.attach(StubRealmServiceBinding(response: "first"), to: tabId, windowId: firstWindow)
        registry.attach(StubRealmServiceBinding(response: "second"), to: tabId, windowId: secondWindow)

        registry.remove(tabId, windowId: firstWindow)

        // Verify through behavior: the surviving window still answers and the
        // closed window can no longer resolve a binding.
        let remaining = try await registry.call(call(), tabId: tabId, windowId: secondWindow)
        XCTAssertEqual(String(data: remaining, encoding: .utf8), "second")
        do {
            _ = try await registry.call(call(), tabId: tabId, windowId: firstWindow)
            XCTFail("The closed window must not resolve a binding")
        } catch {}
    }

    /// Closing a whole window must release the Guest-side registries it owned
    /// while a second window that restored the same tab UUID stays intact.
    @MainActor
    func testClosingAWindowReleasesItsGuestResourcesAndKeepsTheOtherWindow() async throws {
        let tabId = UUID()

        var closedWindow: BrowserViewModel? = BrowserViewModel()
        closedWindow?.tabs = [Tab(id: tabId, title: "Closed window")]
        let closedWindowId = try XCTUnwrap(closedWindow?.windowId)

        let survivingWindow = BrowserViewModel()
        survivingWindow.tabs = [Tab(id: tabId, title: "Surviving window")]
        let survivingWindowId = survivingWindow.windowId

        RealmServiceBindings.shared.attach(
            StubRealmServiceBinding(response: "closed"), to: tabId, windowId: closedWindowId
        )
        RealmServiceBindings.shared.attach(
            StubRealmServiceBinding(response: "surviving"), to: tabId, windowId: survivingWindowId
        )
        CapabilitySessionGrantStore.shared.recordDecision(
            tabId: tabId, windowId: closedWindowId, capability: "host:file-import.pick", granted: true
        )
        CapabilitySessionGrantStore.shared.recordDecision(
            tabId: tabId, windowId: survivingWindowId, capability: "host:file-import.pick", granted: true
        )

        // Releasing the last reference runs the window's deinit, which must
        // tear down this window's Guest resources without touching the other.
        closedWindow = nil

        let surviving = try await RealmServiceBindings.shared.call(
            call(), tabId: tabId, windowId: survivingWindowId
        )
        XCTAssertEqual(String(data: surviving, encoding: .utf8), "surviving")
        do {
            _ = try await RealmServiceBindings.shared.call(
                call(), tabId: tabId, windowId: closedWindowId
            )
            XCTFail("The closed window must not keep a Realm Service binding")
        } catch {}

        XCTAssertEqual(
            CapabilitySessionGrantStore.shared.snapshot(for: tabId, windowId: closedWindowId).grants,
            [:]
        )
        XCTAssertEqual(
            CapabilitySessionGrantStore.shared.snapshot(
                for: tabId, windowId: survivingWindowId
            ).grants,
            ["host:file-import.pick": "granted"]
        )

        withExtendedLifetime(survivingWindow) {}
    }

    @MainActor
    func testAssuranceBadgesAndMonitorsStayIsolatedAcrossWindowsWithSameTabId() async throws {
        let registry = RealmServiceBindings()
        let tabId = UUID()
        let windowA = UUID()
        let windowB = UUID()
        let futureMs = UInt64(Date().timeIntervalSince1970 * 1000) + 60_000

        let trustedJSON = """
        {
          "application": {"status": "CONTROLLED", "unavailableCode": null, "validUntilMs": \(futureMs)},
          "rows": [
            {"actrId": "front-a", "status": "CONTROLLED", "stateDigestHex": "aaa", "findings": [], "unavailableCode": null, "validUntilMs": \(futureMs)},
            {"actrId": "service-a", "status": "CONTROLLED", "stateDigestHex": "bbb", "findings": [], "unavailableCode": null, "validUntilMs": \(futureMs)}
          ]
        }
        """
        let dangerJSON = """
        {
          "application": {"status": "UNCONTROLLED", "unavailableCode": null, "validUntilMs": \(futureMs)},
          "rows": [
            {"actrId": "front-b", "status": "UNCONTROLLED", "stateDigestHex": "ccc", "findings": [], "unavailableCode": null, "validUntilMs": \(futureMs)},
            {"actrId": "service-b", "status": "CONTROLLED", "stateDigestHex": "ddd", "findings": [], "unavailableCode": null, "validUntilMs": \(futureMs)}
          ]
        }
        """

        let streamA = AsyncStream<Bool>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let streamB = AsyncStream<Bool>.makeStream(bufferingPolicy: .bufferingNewest(1))

        registry.attach(StubRealmServiceBinding(response: "a"), to: tabId, windowId: windowA)
        registry.attachAssuranceMonitor(
            for: tabId,
            windowId: windowA,
            query: { try RealmAssurance(json: trustedJSON, front: "front-a", service: "service-a") },
            changes: streamA.stream
        )
        streamA.continuation.yield(true)

        // Attaching window B with the same tabId must not stop window A's monitor
        // or overwrite window A's badge verdict.
        registry.attach(StubRealmServiceBinding(response: "b"), to: tabId, windowId: windowB)
        registry.attachAssuranceMonitor(
            for: tabId,
            windowId: windowB,
            query: { try RealmAssurance(json: dangerJSON, front: "front-b", service: "service-b") },
            changes: streamB.stream
        )
        streamB.continuation.yield(true)

        for _ in 0..<40 {
            if registry.badge(for: tabId, windowId: windowA) == .trusted
                && registry.badge(for: tabId, windowId: windowB) == .danger {
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }

        XCTAssertEqual(registry.badge(for: tabId, windowId: windowA), .trusted)
        XCTAssertEqual(registry.badge(for: tabId, windowId: windowB), .danger)

        // Removing window B clears only window B's badge and leaves window A alive.
        registry.remove(tabId, windowId: windowB)
        XCTAssertNil(registry.badge(for: tabId, windowId: windowB))
        XCTAssertEqual(registry.badge(for: tabId, windowId: windowA), .trusted)

        // Cleanup window A.
        registry.remove(tabId, windowId: windowA)
        streamA.continuation.finish()
        streamB.continuation.finish()
        XCTAssertNil(registry.badge(for: tabId, windowId: windowA))
    }

    @MainActor
    func testActiveTopologyUpdatesStayScopedToTheirWindowAndRejectClosedWindow() throws {
        let registry = RealmServiceBindings()
        let tabId = UUID()
        let windowA = UUID()
        let windowB = UUID()
        let bindingA = StubRealmServiceBinding(response: "a")
        let bindingB = StubRealmServiceBinding(response: "b")

        registry.attach(bindingA, to: tabId, windowId: windowA)
        registry.attach(bindingB, to: tabId, windowId: windowB)

        // Two restored windows sharing a tab UUID can select different edges independently.
        try registry.setActiveTopology("[[\"front\",\"svcA\"]]", tabId: tabId, windowId: windowA)
        try registry.setActiveTopology("[[\"front\",\"svcB\"]]", tabId: tabId, windowId: windowB)
        XCTAssertEqual(bindingA.activeEdges, "[[\"front\",\"svcA\"]]")
        XCTAssertEqual(bindingB.activeEdges, "[[\"front\",\"svcB\"]]")

        // A legacy tab-only call (nil windowId) fails when ambiguous across two live windows.
        XCTAssertThrowsError(
            try registry.setActiveTopology("[[\"front\",\"ambiguous\"]]", tabId: tabId, windowId: nil)
        )
        XCTAssertEqual(bindingA.activeEdges, "[[\"front\",\"svcA\"]]")
        XCTAssertEqual(bindingB.activeEdges, "[[\"front\",\"svcB\"]]")

        // After window A closes, a late update carrying A's window ID must not fall back to B.
        registry.remove(tabId, windowId: windowA)
        XCTAssertThrowsError(
            try registry.setActiveTopology("[[\"front\",\"staleA\"]]", tabId: tabId, windowId: windowA)
        )
        XCTAssertEqual(bindingB.activeEdges, "[[\"front\",\"svcB\"]]")

        // Window B continues to accept its own updates, and legacy tab-only works when unambiguous.
        try registry.setActiveTopology("[[\"front\",\"svcB2\"]]", tabId: tabId, windowId: windowB)
        XCTAssertEqual(bindingB.activeEdges, "[[\"front\",\"svcB2\"]]")
        try registry.setActiveTopology("[[\"front\",\"legacy\"]]", tabId: tabId, windowId: nil)
        XCTAssertEqual(bindingB.activeEdges, "[[\"front\",\"legacy\"]]")
    }

    @MainActor
    func testIdenticalActiveTopologyUpdateDoesNotInvalidateBadgeOrNotifyDiscovery() async throws {
        let registry = RealmServiceBindings()
        let tabId = UUID()
        let discoveryTabId = UUID()
        let windowId = UUID()
        let binding = StubRealmServiceBinding(response: "a")
        let futureMs = UInt64(Date().timeIntervalSince1970 * 1000) + 60_000
        let dangerJSON = """
        {
          "application": {"status": "UNCONTROLLED", "unavailableCode": null, "validUntilMs": \(futureMs)},
          "rows": [
            {"actrId": "front", "status": "UNCONTROLLED", "stateDigestHex": "aaa", "findings": [], "unavailableCode": null, "validUntilMs": \(futureMs)},
            {"actrId": "service", "status": "CONTROLLED", "stateDigestHex": "bbb", "findings": [], "unavailableCode": null, "validUntilMs": \(futureMs)}
          ]
        }
        """

        var queryCount = 0
        var topologyNotifications = 0
        registry.openTabs = { [Tab(id: discoveryTabId, title: "Discovery", systemTabType: .actrDiscovery)] }
        registry.topologyHandler = { _, _ in topologyNotifications += 1 }

        let stream = AsyncStream<Bool>.makeStream(bufferingPolicy: .bufferingNewest(1))
        registry.attach(binding, to: tabId, windowId: windowId)
        registry.attachAssuranceMonitor(
            for: tabId,
            windowId: windowId,
            query: {
                queryCount += 1
                return try RealmAssurance(json: dangerJSON, front: "front", service: "service")
            },
            changes: stream.stream
        )
        defer {
            registry.remove(tabId, windowId: windowId)
            stream.continuation.finish()
        }

        stream.continuation.yield(true)
        for _ in 0..<40 {
            if registry.badge(for: tabId, windowId: windowId) == .danger { break }
            try await Task.sleep(for: .milliseconds(25))
        }
        XCTAssertEqual(registry.badge(for: tabId, windowId: windowId), .danger)

        // First selection changes edges: triggers one refresh and one Discovery notification.
        try registry.setActiveTopology("[[\"front\",\"svcA\"]]", tabId: tabId, windowId: windowId)
        XCTAssertEqual(topologyNotifications, 1)
        for _ in 0..<40 {
            if registry.badge(for: tabId, windowId: windowId) == .danger, queryCount >= 2 { break }
            try await Task.sleep(for: .milliseconds(25))
        }
        XCTAssertEqual(registry.badge(for: tabId, windowId: windowId), .danger)
        let queriesAfterChange = queryCount

        // Repeating the identical edges during streaming must not invalidate the
        // badge to .unknown, re-query assurance, or notify Discovery again.
        try registry.setActiveTopology("[[\"front\",\"svcA\"]]", tabId: tabId, windowId: windowId)
        try registry.setActiveTopology("[[\"front\",\"svcA\"]]", tabId: tabId, windowId: windowId)
        XCTAssertEqual(registry.badge(for: tabId, windowId: windowId), .danger)
        XCTAssertEqual(topologyNotifications, 1)
        XCTAssertEqual(queryCount, queriesAfterChange)
    }

    func testTargetCacheReusesHealthyServiceAndRediscoversOnExpiryOrFailure() async throws {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var cache = RealmServiceTargetCache(ttl: .seconds(30))
        cache.recordVerified(targetA, at: start)

        var reuseCount = 0
        var rediscoverCount = 0

        for poll in 0..<50 {
            let now = start.advanced(by: .milliseconds(poll * 500))
            let outcome = try await RealmServiceBinding.resolveCallConnection(
                currentTarget: targetA,
                cache: cache,
                now: now,
                reuse: {
                    reuseCount += 1
                    return targetA
                },
                rediscover: {
                    rediscoverCount += 1
                    return targetB
                }
            )
            XCTAssertEqual(outcome.connection, targetA)
            XCTAssertFalse(outcome.rediscovered)
        }
        XCTAssertEqual(reuseCount, 50)
        XCTAssertEqual(rediscoverCount, 0)

        // Forced rediscovery immediately switches to replacement peer.
        let forced = try await RealmServiceBinding.resolveCallConnection(
            currentTarget: targetA,
            cache: cache,
            forceRediscover: true,
            now: start.advanced(by: .seconds(2)),
            reuse: { targetA },
            rediscover: {
                rediscoverCount += 1
                return targetB
            }
        )
        XCTAssertEqual(forced.connection, targetB)
        XCTAssertTrue(forced.rediscovered)
        XCTAssertEqual(rediscoverCount, 1)

        // Invalidation clears matching target and forces rediscovery.
        cache.invalidate(ifTarget: targetA)
        let afterInvalidation = try await RealmServiceBinding.resolveCallConnection(
            currentTarget: targetA,
            cache: cache,
            now: start.advanced(by: .seconds(5)),
            reuse: { targetA },
            rediscover: {
                rediscoverCount += 1
                return targetB
            }
        )
        XCTAssertEqual(afterInvalidation.connection, targetB)
        XCTAssertTrue(afterInvalidation.rediscovered)
        XCTAssertEqual(rediscoverCount, 2)

        // TTL expiry refreshes discovery.
        let refreshedAt = start.advanced(by: .seconds(5))
        cache.recordVerified(targetB, at: refreshedAt)
        XCTAssertTrue(cache.isFresh(for: targetB, at: refreshedAt.advanced(by: .seconds(29))))
        XCTAssertFalse(cache.isFresh(for: targetB, at: refreshedAt.advanced(by: .seconds(30))))

        XCTAssertTrue(RealmServiceBinding.shouldInvalidateDiscoveredTarget(
            ActrBindings.ActrError.ConnectionNotReady(info: ActrBindings.ConnectionNotReadyInfo(retryAfterMs: 100))
        ))
        XCTAssertTrue(RealmServiceBinding.shouldInvalidateDiscoveredTarget(
            ActrBindings.ActrError.DeliveryUncertain(operationId: "op-1", cause: "transport retired")
        ))
        XCTAssertTrue(RealmServiceBinding.shouldInvalidateDiscoveredTarget(ActrBindings.ActrError.Unavailable(msg: "peer down")))
        XCTAssertTrue(RealmServiceBinding.shouldInvalidateDiscoveredTarget(ActrBindings.ActrError.TimedOut))
        XCTAssertTrue(RealmServiceBinding.shouldInvalidateDiscoveredTarget(ActrBindings.ActrError.NotFound(msg: "missing")))
        XCTAssertTrue(RealmServiceBinding.shouldInvalidateDiscoveredTarget(RealmServiceError(message: "SessionExpired")))
        XCTAssertFalse(RealmServiceBinding.shouldInvalidateDiscoveredTarget(RealmServiceError(message: "Invalid request payload")))
    }

    func testRemoteConnectionNotReadyDispatchesOnceWithoutReplayAndNextCallRediscovers() async throws {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var currentTarget = targetA
        var cache = RealmServiceTargetCache(ttl: .seconds(30))
        cache.recordVerified(targetA, at: start)

        var dispatchedTargets: [ActrBindings.ActrId] = []
        var rediscoverCount = 0
        var connectionNotReadyNotified = 0

        func selectConnection(at now: ContinuousClock.Instant) async throws -> (ActrBindings.ActrId, RealmServiceBinding.ConnectionSelectionSource) {
            let outcome = try await RealmServiceBinding.resolveCallConnection(
                currentTarget: currentTarget,
                cache: cache,
                now: now,
                reuse: { currentTarget },
                rediscover: {
                    rediscoverCount += 1
                    currentTarget = targetB
                    cache.recordVerified(targetB, at: now)
                    return targetB
                }
            )
            return (outcome.connection, outcome.rediscovered ? .rediscovered : .cached)
        }

        do {
            _ = try await RealmServiceBinding.dispatchCall(
                select: { try await selectConnection(at: start.advanced(by: .seconds(1))) },
                dispatch: { target in
                    dispatchedTargets.append(target)
                    throw ActrBindings.ActrError.ConnectionNotReady(
                        info: ActrBindings.ConnectionNotReadyInfo(retryAfterMs: 100)
                    )
                },
                invalidateTarget: { target in cache.invalidate(ifTarget: target) },
                onConnectionNotReady: { _ in connectionNotReadyNotified += 1 }
            )
            XCTFail("Remote ConnectionNotReady must propagate without replaying.")
        } catch let error as ActrBindings.ActrError {
            guard case .ConnectionNotReady = error else {
                return XCTFail("Expected ConnectionNotReady, got \(error)")
            }
        }

        XCTAssertEqual(dispatchedTargets, [targetA])
        XCTAssertEqual(rediscoverCount, 0)
        XCTAssertEqual(connectionNotReadyNotified, 1)
        XCTAssertFalse(cache.isFresh(for: targetA, at: start.advanced(by: .seconds(1))))

        let reply: String = try await RealmServiceBinding.dispatchCall(
            select: { try await selectConnection(at: start.advanced(by: .seconds(2))) },
            dispatch: { target in
                dispatchedTargets.append(target)
                return "ok-\(target.serialNumber)"
            },
            invalidateTarget: { target in cache.invalidate(ifTarget: target) },
            onConnectionNotReady: { _ in connectionNotReadyNotified += 1 }
        )
        XCTAssertEqual(reply, "ok-2")
        XCTAssertEqual(dispatchedTargets, [targetA, targetB])
        XCTAssertEqual(rediscoverCount, 1)
    }

    func testPinnedReplyPeerFailureNeverDispatchesToReplacementUntilReregistration() async throws {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var currentTarget = targetA
        var pinnedReplyTarget: ActrBindings.ActrId? = targetA
        var cache = RealmServiceTargetCache(ttl: .seconds(30))
        cache.recordVerified(targetA, at: start)

        var dispatchedTargets: [ActrBindings.ActrId] = []
        var rediscoverCount = 0
        var failRepliesTargets: [ActrBindings.ActrId] = []

        func selectReplyConnection(at now: ContinuousClock.Instant) async throws -> (ActrBindings.ActrId, RealmServiceBinding.ConnectionSelectionSource) {
            try await RealmServiceReplySelection.resolve(pinned: {
                guard let pinned = pinnedReplyTarget else { return nil }
                return (pinned, .pinned)
            }) {
                let outcome = try await RealmServiceBinding.resolveCallConnection(
                    currentTarget: currentTarget,
                    cache: cache,
                    now: now,
                    reuse: { currentTarget },
                    rediscover: {
                        rediscoverCount += 1
                        currentTarget = targetB
                        cache.recordVerified(targetB, at: now)
                        return targetB
                    }
                )
                return (outcome.connection, outcome.rediscovered ? .rediscovered : .cached)
            }
        }

        do {
            _ = try await RealmServiceBinding.dispatchCall(
                select: { try await selectReplyConnection(at: start.advanced(by: .seconds(1))) },
                dispatch: { target in
                    dispatchedTargets.append(target)
                    throw ActrBindings.ActrError.ConnectionNotReady(
                        info: ActrBindings.ConnectionNotReadyInfo(retryAfterMs: 100)
                    )
                },
                invalidateTarget: { target in cache.invalidate(ifTarget: target) },
                onConnectionNotReady: { target in
                    failRepliesTargets.append(target)
                    if pinnedReplyTarget == target {
                        pinnedReplyTarget = nil
                    }
                }
            )
            XCTFail("Pinned reply peer failure must surface peer loss to the caller.")
        } catch let error as ActrBindings.ActrError {
            guard case .ConnectionNotReady = error else {
                return XCTFail("Expected ConnectionNotReady, got \(error)")
            }
        }

        XCTAssertEqual(failRepliesTargets, [targetA])
        XCTAssertNil(pinnedReplyTarget)
        XCTAssertEqual(dispatchedTargets, [targetA])
        XCTAssertEqual(rediscoverCount, 0)

        let reregistered = try await selectReplyConnection(at: start.advanced(by: .seconds(2)))
        XCTAssertEqual(reregistered.0, targetB)
        XCTAssertEqual(reregistered.1, .rediscovered)
        XCTAssertEqual(rediscoverCount, 1)
        pinnedReplyTarget = reregistered.0

        let reply: String = try await RealmServiceBinding.dispatchCall(
            select: { try await selectReplyConnection(at: start.advanced(by: .seconds(2))) },
            dispatch: { target in
                dispatchedTargets.append(target)
                return "reply-from-\(target.serialNumber)"
            },
            invalidateTarget: { target in cache.invalidate(ifTarget: target) },
            onConnectionNotReady: { _ in }
        )
        XCTAssertEqual(reply, "reply-from-2")
        XCTAssertEqual(dispatchedTargets, [targetA, targetB])
    }

    func testDeliveryUncertainDispatchesOnceInvalidatesCacheAndNextPollRediscovers() async throws {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var currentTarget = targetA
        var cache = RealmServiceTargetCache(ttl: .seconds(30))
        cache.recordVerified(targetA, at: start)

        var dispatchedTargets: [ActrBindings.ActrId] = []
        var rediscoverCount = 0

        func selectConnection(at now: ContinuousClock.Instant) async throws -> (ActrBindings.ActrId, RealmServiceBinding.ConnectionSelectionSource) {
            let outcome = try await RealmServiceBinding.resolveCallConnection(
                currentTarget: currentTarget,
                cache: cache,
                now: now,
                reuse: { currentTarget },
                rediscover: {
                    rediscoverCount += 1
                    currentTarget = targetB
                    cache.recordVerified(targetB, at: now)
                    return targetB
                }
            )
            return (outcome.connection, outcome.rediscovered ? .rediscovered : .cached)
        }

        do {
            _ = try await RealmServiceBinding.dispatchCall(
                select: { try await selectConnection(at: start.advanced(by: .seconds(1))) },
                dispatch: { target in
                    dispatchedTargets.append(target)
                    throw ActrBindings.ActrError.DeliveryUncertain(
                        operationId: "poll-1",
                        cause: "WebRTC transport retired"
                    )
                },
                invalidateTarget: { target in cache.invalidate(ifTarget: target) },
                onConnectionNotReady: { _ in
                    XCTFail("DeliveryUncertain must not invoke ConnectionNotReady teardown.")
                }
            )
            XCTFail("DeliveryUncertain must propagate without replaying.")
        } catch let error as ActrBindings.ActrError {
            guard case .DeliveryUncertain = error else {
                return XCTFail("Expected DeliveryUncertain, got \(error)")
            }
        }

        XCTAssertEqual(dispatchedTargets, [targetA])
        XCTAssertEqual(rediscoverCount, 0)
        XCTAssertFalse(cache.isFresh(for: targetA, at: start.advanced(by: .seconds(1))))

        let reply: String = try await RealmServiceBinding.dispatchCall(
            select: { try await selectConnection(at: start.advanced(by: .seconds(2))) },
            dispatch: { target in
                dispatchedTargets.append(target)
                return "poll-ok-\(target.serialNumber)"
            },
            invalidateTarget: { target in cache.invalidate(ifTarget: target) },
            onConnectionNotReady: { _ in }
        )
        XCTAssertEqual(reply, "poll-ok-2")
        XCTAssertEqual(dispatchedTargets, [targetA, targetB])
        XCTAssertEqual(rediscoverCount, 1)
    }

    func testPublishStartupEmitsRuntimeChangesOnlyWhenConnectionIDChanges() async throws {
        let realm = "demo@example.test"
        let packages = [
            RealmPackageInfo(
                reference: "front",
                href: "https://cdn.example/front.actr",
                sha256: String(repeating: "a", count: 64),
                actrType: "example.test/front@1.0.0",
                displayName: "Front",
                dependencies: [RealmDependencyInfo(alias: "primary", targetPackage: "service")],
                localPath: nil
            ),
            RealmPackageInfo(
                reference: "service",
                href: "https://cdn.example/service.actr",
                sha256: String(repeating: "b", count: 64),
                actrType: "example.test/service@1.0.0",
                displayName: "Service",
                dependencies: [],
                localPath: nil
            ),
        ]
        let profile = AppProfileInfo(
            realmName: realm,
            applicationTemplateId: "demo",
            displayName: "Demo",
            status: "active",
            sequence: 1,
            primaryPackage: "service",
            frontPackage: "front",
            packages: packages,
            packageHref: packages[0].href,
            packageSha256: packages[0].sha256,
            packageType: packages[0].actrType,
            serviceHref: packages[1].href,
            serviceSha256: packages[1].sha256,
            serviceType: packages[1].actrType,
            issuerUrl: "https://issuer.example.test",
            providerId: "example.test",
            verifier: nil
        )
        let binding = try await RealmServiceBinding.makeForDiscoveryTesting(
            profile: profile,
            tabId: UUID().uuidString
        )

        let firstConnection = UUID()
        let secondConnection = UUID()

        // Initial publish emits once; repeated cached RPC publishes with the
        // same connection ID must not re-emit and trigger badge/RouteCandidates storms.
        for _ in 0..<20 {
            await binding.publishRuntimeConnectionID(firstConnection)
        }
        let afterFirst = await binding.runtimeChangeEmissionsForTesting
        XCTAssertEqual(afterFirst, [true])

        // Replacing the runtime connection emits once more; repeats do not.
        for _ in 0..<5 {
            await binding.publishRuntimeConnectionID(secondConnection)
        }
        let afterSecond = await binding.runtimeChangeEmissionsForTesting
        XCTAssertEqual(afterSecond, [true, true])

        await binding.stop()
        let afterStop = await binding.runtimeChangeEmissionsForTesting
        XCTAssertEqual(afterStop, [true, true, false])
    }

    func testTargetCacheGenerationBlocksStaleDiscoveryWriteBack() {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var cache = RealmServiceTargetCache(ttl: .seconds(30))

        // Case 1: invalidation while cache is empty (initial discovery in flight).
        let emptyGeneration = cache.generation
        cache.invalidate(ifTarget: targetA)
        XCTAssertNotEqual(cache.generation, emptyGeneration)
        XCTAssertFalse(cache.recordVerified(targetA, expectedGeneration: emptyGeneration, at: start))
        XCTAssertNil(cache.target)

        // Fresh discovery using the current generation writes through.
        let currentGeneration = cache.generation
        XCTAssertTrue(cache.recordVerified(targetA, expectedGeneration: currentGeneration, at: start))
        XCTAssertTrue(cache.isFresh(for: targetA, at: start.advanced(by: .seconds(1))))

        // Case 2: invalidation while a rediscovery for targetA is in flight.
        let inFlightGeneration = cache.generation
        cache.invalidate(ifTarget: targetA)
        XCTAssertFalse(cache.recordVerified(targetA, expectedGeneration: inFlightGeneration, at: start.advanced(by: .seconds(2))))
        XCTAssertNil(cache.target)

        // Invalidating a different target while targetB is cached leaves targetB intact.
        let freshGeneration = cache.generation
        XCTAssertTrue(cache.recordVerified(targetB, expectedGeneration: freshGeneration, at: start.advanced(by: .seconds(3))))
        let generationBeforeNoop = cache.generation
        cache.invalidate(ifTarget: targetA)
        XCTAssertEqual(cache.generation, generationBeforeNoop)
        XCTAssertEqual(cache.target, targetB)
    }
}
