import ActriumIPC
import Foundation
import Testing
@testable import Actrium

@MainActor
struct RealmAssuranceTests {
    private func topology(
        ids: [String] = ["dependency"], active: Bool = false, complete: Bool = true, serviceActive: Bool = true
    ) -> RealmServiceBinding.DiscoveryResult {
        var edges = serviceActive ? [["front", "service"]] : []
        if active { edges.append([serviceActive ? "service" : "front", "worker"]) }
        let snapshot = RealmDiscoverySnapshot(
            realm: "app", frontPackage: "front", primaryPackage: "service",
            packages: ["front", "service", "worker"].map { .init(reference: $0, actrType: $0, dependencies: []) },
            connection: .init(frontId: "front", serviceId: "service", kind: .rpc),
            instances: [
                .init(actrType: "front", actrIds: ["front"]),
                .init(actrType: "service", actrIds: ["service"], limitReached: !complete),
                .init(actrType: "worker", actrIds: ids),
            ],
            activeEdges: edges
        )
        return .init(snapshot: snapshot, validate: {})
    }

    private func payload(_ front: String, _ service: String, until: UInt64) -> String {
        """
        {"application":{"status":"UNKNOWN"},"rows":[
          {"actrId":"front","status":"\(front)","stateDigestHex":"a","validUntilMs":\(until),"findings":[]},
          {"actrId":"service","status":"\(service)","stateDigestHex":"b","validUntilMs":200,"findings":[]},
          {"actrId":"dependency","status":"UNCONTROLLED","stateDigestHex":"c","validUntilMs":300,"findings":[]}
        ]}
        """
    }

    private func result(_ front: String, _ service: String, until: UInt64 = 100, ids: Set<String> = [], complete: Bool = true,
                        serviceActive: Bool = true) throws -> RealmAssurance {
        try RealmAssurance(
            json: payload(front, service, until: until),
            discovery: topology(ids: Array(ids), active: !ids.isEmpty, complete: complete, serviceActive: serviceActive)
        )
    }

    @Test(.timeLimit(.minutes(1))) func tabQueriesInactiveNodesWithoutViewersAndReusesItsGraph() async throws {
        var discoveries = 0
        var batches = 0
        let published = AsyncStream<RealmAssurance>.makeStream()
        var results = published.stream.makeAsyncIterator()
        let monitor = RealmAssuranceMonitor(query: { previous in
            if previous == nil { discoveries += 1 }
            let graph = previous ?? topology(active: discoveries > 1)
            return try await RealmAssurance.query(graph) { front, service, ids in
                batches += 1
                #expect(front == "front" && service == "service")
                #expect(ids == ["dependency"])
                return (payload("PRECHECK_CONTROLLED", "CONTROLLED", until: UInt64(100 * batches)), nil)
            }
        }, didUpdate: { published.continuation.yield($0) }, badge: { _ in })
        defer { monitor.stop() }
        monitor.refresh()
        let first = try #require(await results.next())
        #expect(first.rows.last?.status == "UNCONTROLLED")
        #expect(first.state(at: 0) == .fair)
        #expect(batches == 1)

        let source = UUID(), binding = UUID()
        let pages = [UUID(), UUID()].map {
            RealmDiscoveryAssuranceScope(tabId: $0, sourceTabId: source, sourceBindingId: binding, discoveryId: UUID())
        }
        for scope in pages {
            let review = try #require(await monitor.current()?.review(for: scope))
            #expect(review.source == scope && review.reviewId == scope.discoveryId)
            #expect(review.rows.count == 3)
        }
        #expect(batches == 1)
        monitor.resume()
        let second = try #require(await results.next())
        #expect(batches == 2 && discoveries == 1)
        for scope in pages {
            let review = second.review(for: scope)
            #expect(review.reviewId == first.review(for: scope).reviewId)
            #expect(review.rows.first?.validUntilMs == 200)
        }
        #expect(second.state(at: 101) == .fair)
        #expect(second.state(at: 200) == .unknown)
        monitor.topologyChanged()
        let changed = try #require(await results.next())
        #expect(changed.state(at: 0) == .danger)
        #expect(batches == 3 && discoveries == 2)
    }

    @Test func sharedRoundsIncludeAllFrontsAndOnlyCountActiveBoundInstances() throws {
        func graph(missing: Bool) -> RealmServiceBinding.DiscoveryResult {
            let snapshot = RealmDiscoverySnapshot(
                realm: "app", frontPackage: "f", primaryPackage: "s",
                packages: [
                    .init(reference: "f", actrType: "front@1", dependencies: []),
                    .init(reference: "s", actrType: "service@1", dependencies: []),
                    .init(reference: "w", actrType: "search@1", dependencies: []),
                    .init(reference: "i", actrType: "inactive@1", dependencies: []),
                ],
                connection: .init(frontId: "front", serviceId: "service", kind: .rpc),
                instances: [
                    .init(actrType: "front@1", actrIds: ["front", "other"]),
                    .init(actrType: "service@1", actrIds: ["service"]),
                    .init(actrType: "search@1", actrIds: missing ? [] : ["a"]),
                    .init(actrType: "inactive@1", actrIds: ["idle"]),
                ],
                activeEdges: [["front", "service"], ["service", "search"]]
            )
            return .init(snapshot: snapshot, validate: {})
        }
        func verdict(_ expiry: UInt64, other: String = "PRECHECK_CONTROLLED", missing: Bool = false, search: String = "UNCONTROLLED") throws -> RealmAssurance {
            let json = """
            {"application":{"status":"UNKNOWN"},"rows":[
              {"actrId":"front","status":"CONTROLLED","stateDigestHex":"f","validUntilMs":300,"findings":[]},
              {"actrId":"service","status":"CONTROLLED","stateDigestHex":"s","validUntilMs":300,"findings":[]},
              {"actrId":"other","status":"\(other)","stateDigestHex":"o","validUntilMs":300,"findings":[]},
              {"actrId":"a","status":"\(search)","stateDigestHex":"a","validUntilMs":\(expiry),"findings":[{"code":"UNVERIFIED_PACKAGE_ARTIFACT","result":"PRECHECK_CONTROLLED"}]},
              {"actrId":"idle","status":"UNCONTROLLED","stateDigestHex":"i","validUntilMs":300,"findings":[]}
            ]}
            """
            return try RealmAssurance(json: json, discovery: graph(missing: missing))
        }
        let renewed = try verdict(200)
        #expect(renewed.rows.count == 5)
        #expect(try verdict(200, search: "CONTROLLED").state(at: 101) == .fair)
        #expect(renewed.state(at: 101) == .danger)
        #expect(renewed.state(at: 200) == .unknown)
        #expect(try verdict(200, missing: true).state(at: 0) == .unknown)
        #expect(try verdict(200, other: "UNCONTROLLED", missing: true).state(at: 0) == .danger)
    }

    @Test func badgeFollowsActiveDependencies() throws {
        let edges = [["front", "service"], ["service", "search"], ["search", "service"], ["idle", "other"]]
        #expect(RealmAssurance.reachable("front@1", edges) == ["front", "service", "search"])
        #expect(!RealmAssurance.reachable("front@1", [edges[0]]).contains("search"))
        let active = try result("UNKNOWN", "CONTROLLED", ids: ["dependency"])
        #expect(active.state(at: 0) == .danger)
        #expect(active.state(at: 300) == .unknown)
        #expect(try result("CONTROLLED", "CONTROLLED", ids: ["missing"]).state(at: 0) == .unknown)
        #expect(try result("CONTROLLED", "CONTROLLED", complete: false).state(at: 0) == .unknown)
    }

    @Test func inactiveDependenciesDoNotAffectTheBadge() throws {
        #expect(try result("PRECHECK_CONTROLLED", "UNCONTROLLED", serviceActive: false).state(at: 0) == .fair)
        #expect(try result("CONTROLLED", "CONTROLLED", ids: ["dependency"], serviceActive: false).state(at: 0) == .danger)
        #expect(try result("CONTROLLED", "CONTROLLED").state(at: 0) == .trusted)
        #expect(try result("PRECHECK_CONTROLLED", "CONTROLLED").state(at: 0) == .fair)
        #expect(try result("CONTROLLED", "UNKNOWN").state(at: 0) == .unknown)
        #expect(try result("UNKNOWN", "CONTROLLED").state(at: 0) == .unknown)
        #expect(try result("UNCONTROLLED", "UNKNOWN").state(at: 0) == .danger)
        #expect(try result("PRECHECK_CONTROLLED", "UNCONTROLLED").state(at: 0) == .danger)
        let expiring = try result("UNCONTROLLED", "UNKNOWN")
        #expect(expiring.state(at: 100) == .unknown)
        #expect(expiring.state(at: 200) == .unknown)
    }

    @Test func expiredOrMissingProofCannotTurnTheBadgeGreen() throws {
        let json = """
        {"application":{"status":"CONTROLLED"},"rows":[
          {"actrId":"front","status":"CONTROLLED","validUntilMs":100,"findings":[]},
          {"actrId":"service","status":"CONTROLLED","stateDigestHex":"s","validUntilMs":200,"findings":[]}
        ]}
        """
        let value = try RealmAssurance(json: json, discovery: topology())
        #expect(value.state(at: 0) == .unknown)
        #expect(value.nextExpiry(after: 100) == 200)
        #expect(value.nextExpiry(after: 200) == nil)
        #expect(RealmAssurance(unavailable: "VERIFIER_NOT_CONFIGURED").state(at: 0) == .unknown)
    }

    @Test(.timeLimit(.minutes(1))) func startsAssuranceWithoutGuestTrafficAndRetriesOfflineService() async throws {
        let events = AsyncStream<Bool>.makeStream()
        let results = AsyncStream<Bool>.makeStream()
        var queries = results.stream.makeAsyncIterator()
        var attempts = 0
        let monitor = RealmAssuranceMonitor(query: { _ in
            results.continuation.yield(true)
            return RealmAssurance(unavailable: "VERIFIER_UNAVAILABLE")
        }, badge: { _ in })
        defer { monitor.stop() }
        monitor.observe(events.stream)
        monitor.startConnection(retryDelay: .milliseconds(1)) {
            attempts += 1
            if attempts == 1 { throw URLError(.notConnectedToInternet) }
            events.continuation.yield(true)
        }
        #expect(attempts == 0)
        #expect(await queries.next() == true)
        #expect(attempts == 2)
    }

    @Test(.timeLimit(.minutes(1))) func aLiveRuntimeCancelsBackgroundRetries() async {
        let events = AsyncStream<Bool>.makeStream()
        let updates = AsyncStream<String>.makeStream()
        var received = updates.stream.makeAsyncIterator()
        let monitor = RealmAssuranceMonitor(query: { _ in
            updates.continuation.yield("assessed")
            return RealmAssurance(unavailable: "VERIFIER_UNAVAILABLE")
        }, badge: { _ in })
        defer { monitor.stop() }
        monitor.observe(events.stream)
        monitor.startConnection {
            updates.continuation.yield("connecting")
            defer { updates.continuation.yield("finished") }
            try await Task.sleep(for: .seconds(30))
            Issue.record("The background connector outlived the runtime transition")
        }
        monitor.startConnection { Issue.record("The binding already has a startup task") }
        #expect(await received.next() == "connecting")
        events.continuation.yield(true)
        let first = await received.next()
        let second = await received.next()
        #expect(Set([first, second]) == ["finished", "assessed"])
    }

    @Test func removalBeforeBackgroundStartupDoesNotConnect() async {
        let monitor = RealmAssuranceMonitor(query: { _ in
            Issue.record("A removed binding must not be queried")
            return RealmAssurance(unavailable: "VERIFIER_UNAVAILABLE")
        }, badge: { _ in })
        monitor.startConnection { Issue.record("A removed binding must not start") }
        monitor.stop()
        await Task.yield()
    }

    @Test(.timeLimit(.minutes(1))) func disconnectAndResumeFollowTheLiveRuntime() async throws {
        let events = AsyncStream<Bool>.makeStream()
        let updates = AsyncStream<TabSecurityState>.makeStream()
        var badges = updates.stream.makeAsyncIterator()
        let expiry = UInt64(Date().timeIntervalSince1970 * 1000) + 60_000
        let value = try result("UNCONTROLLED", "UNKNOWN", until: expiry)
        let monitor = RealmAssuranceMonitor(query: { _ in value }, badge: { updates.continuation.yield($0) })
        defer { monitor.stop() }
        monitor.observe(events.stream)
        events.continuation.yield(true)
        #expect(await badges.next() == .unknown)
        #expect(await badges.next() == .danger)
        monitor.topologyChanged()
        #expect(await badges.next() == .unknown)
        #expect(await badges.next() == .danger)
        monitor.resume()
        #expect(await badges.next() == .danger)
        events.continuation.yield(false)
        #expect(await badges.next() == .unknown)
        events.continuation.yield(true)
        #expect(await badges.next() == .unknown)
        #expect(await badges.next() == .danger)
    }

    @Test(.timeLimit(.minutes(1))) func reconnectRejectsThePreviousRoundEvenForTheSameRuntime() async throws {
        let events = AsyncStream<Bool>.makeStream()
        let started = AsyncStream<Int>.makeStream()
        var rounds = started.stream.makeAsyncIterator()
        let updates = AsyncStream<TabSecurityState>.makeStream()
        var badges = updates.stream.makeAsyncIterator()
        var calls = 0
        var release: CheckedContinuation<Void, Never>?
        let expiry = UInt64(Date().timeIntervalSince1970 * 1000) + 60_000
        let old = try result("UNCONTROLLED", "UNKNOWN", until: expiry)
        let current = try result("UNKNOWN", "UNKNOWN", until: expiry)
        let monitor = RealmAssuranceMonitor(query: { _ in
            calls += 1
            started.continuation.yield(calls)
            if calls == 1 {
                await withCheckedContinuation { release = $0 }
                return old
            }
            return current
        }, badge: { updates.continuation.yield($0) })
        defer { monitor.stop() }
        monitor.observe(events.stream)
        events.continuation.yield(true)
        #expect(await rounds.next() == 1)
        events.continuation.yield(true)
        #expect(await rounds.next() == 2)
        release?.resume()
        await Task.yield()
        updates.continuation.finish()
        while let state = await badges.next() { #expect(state != .danger) }
    }

    @Test(.timeLimit(.minutes(1))) func malformedVerifierDataClearsAnEarlierVerdict() async throws {
        let updates = AsyncStream<TabSecurityState>.makeStream()
        var badges = updates.stream.makeAsyncIterator()
        let expiry = UInt64(Date().timeIntervalSince1970 * 1000) + 60_000
        let value = try result("UNCONTROLLED", "UNKNOWN", until: expiry)
        var calls = 0
        let monitor = RealmAssuranceMonitor(query: { _ in
            calls += 1
            if calls == 1 { return value }
            return try RealmAssurance(json: "{}", discovery: topology())
        }, badge: { updates.continuation.yield($0) })
        defer { monitor.stop() }
        monitor.refresh()
        monitor.refresh()
        #expect(await badges.next() == .danger)
        #expect(calls == 1)
        monitor.resume()
        #expect(await badges.next() == .unknown)
        #expect(calls == 2)
    }

    @Test(.timeLimit(.minutes(1))) func stoppedMonitorRejectsLateResults() async throws {
        let started = AsyncStream<Bool>.makeStream()
        let release = AsyncStream<Bool>.makeStream()
        var queries = started.stream.makeAsyncIterator()
        var badges: [TabSecurityState] = []
        let value = try result("UNCONTROLLED", "CONTROLLED", until: UInt64(Date().timeIntervalSince1970 * 1000) + 60_000)
        let monitor = RealmAssuranceMonitor(query: { _ in
            started.continuation.yield(true)
            for await _ in release.stream { break }
            return value
        }, badge: { badges.append($0) })
        monitor.refresh()
        #expect(await queries.next() == true)
        monitor.stop()
        release.continuation.finish()
        await Task.yield()
        #expect(badges == [.unknown])
    }
}
