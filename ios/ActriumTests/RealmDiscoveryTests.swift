import ActriumCore
import XCTest
@testable import Actrium

/// Locks the iOS ACTR Discovery surface: system-tab routing plus the DTO
/// contract the React Native Discovery page decodes. Full graph discovery runs
/// against a live Realm and is covered by manual verification instead.
@MainActor
final class RealmDiscoveryTests: XCTestCase {

    // MARK: - Routing

    func testActrDiscoveryAboutURLParses() {
        XCTAssertEqual(SystemTabType.from(input: "about:actr-discovery"), .actrDiscovery)
        XCTAssertEqual(SystemTabType.from(input: "  ABOUT:ACTR-Discovery\n"), .actrDiscovery)
        XCTAssertEqual(SystemTabType.actrDiscovery.aboutURL.absoluteString, "about:actr-discovery")
        XCTAssertTrue(SystemTabType.actrDiscovery.isTabBacked)
        XCTAssertEqual(SystemTabType.actrDiscovery.title, "ACTR Discovery")
    }

    // MARK: - Bridge

    func testDiscoveryRequiresTheDiscoverySystemTab() async throws {
        let registry = RealmServiceBindings()
        let tabId = UUID()
        registry.openTabs = { [Tab(id: tabId, title: "Not discovery")] }

        let reply = try await registry.discoveryReply(
            for: RealmDiscoveryRequest(id: UUID(), operation: .listTabs), from: tabId
        ) { _ in }

        guard case .failure(let failure) = reply.payload else {
            return XCTFail("Expected a failure payload for a non-discovery tab")
        }
        XCTAssertTrue(failure.message.contains("ACTR Discovery"))
    }

    func testListTabsDropsTabsWithoutARealmBinding() async throws {
        let registry = RealmServiceBindings()
        let discoveryTabId = UUID()
        let unboundTabId = UUID()
        registry.openTabs = {
            [
                Tab(id: discoveryTabId, title: "Discovery", systemTabType: .actrDiscovery),
                Tab(id: unboundTabId, title: "Realm without a binding"),
            ]
        }

        let reply = try await registry.discoveryReply(
            for: RealmDiscoveryRequest(id: UUID(), operation: .listTabs), from: discoveryTabId
        ) { _ in }

        guard case .tabs(let tabs) = reply.payload else {
            return XCTFail("Expected a tabs payload")
        }
        XCTAssertTrue(tabs.isEmpty)
    }

    /// A retarget can switch Services under the same Front; only the runtime
    /// connection ID changes, so the old snapshot must be rejected for assurance.
    func testStaleSnapshotRejectedWhenServiceRetargetsUnderSameFront() {
        let snapshotConnection = UUID()
        XCTAssertNoThrow(try RealmServiceBinding.validateDiscoveryConnection(
            publishedID: snapshotConnection, connectionID: snapshotConnection
        ))

        let retargetedConnection = UUID()
        XCTAssertThrowsError(try RealmServiceBinding.validateDiscoveryConnection(
            publishedID: retargetedConnection, connectionID: snapshotConnection
        )) { error in
            XCTAssertTrue(error is RealmDiscoveryConnectionChanged)
        }

        // A stopped binding clears the published ID and rejects every snapshot.
        XCTAssertThrowsError(try RealmServiceBinding.validateDiscoveryConnection(
            publishedID: nil, connectionID: snapshotConnection
        ))
    }

    func testSourceInvalidationThrowsConnectionChanged() {
        let registry = RealmServiceBindings()
        let discoveryTabId = UUID()
        let sourceTabId = UUID()
        registry.openTabs = {
            [
                Tab(id: discoveryTabId, title: "Discovery", systemTabType: .actrDiscovery),
                Tab(id: sourceTabId, title: "Source"),
            ]
        }
        XCTAssertNoThrow(try registry.validateDiscoverySourceTabs(
            sourceTabId: sourceTabId, discoveryTabId: discoveryTabId
        ))

        // The source tab closes after the first connection update.
        registry.openTabs = { [Tab(id: discoveryTabId, title: "Discovery", systemTabType: .actrDiscovery)] }
        XCTAssertThrowsError(try registry.validateDiscoverySourceTabs(
            sourceTabId: sourceTabId, discoveryTabId: discoveryTabId
        )) { error in
            XCTAssertTrue(error is RealmDiscoveryConnectionChanged)
        }
    }

    /// The consumer must re-run the connection validator before delivering a
    /// progress update, so a Service switch between producing and consuming the
    /// update can never emit stale data to the page.
    func testStaleProgressUpdateIsNeverEmitted() async {
        var emitted: [RealmDiscoveryProgress] = []
        let update = RealmDiscoveryProgress.instances(
            RealmDiscoveryInstances(actrType: "type", actrIds: ["actr"])
        )

        do {
            try await RealmServiceBindings.publishDiscoveryUpdate(
                update, validate: { throw RealmDiscoveryConnectionChanged() }
            ) { emitted.append($0) }
            XCTFail("Expected the stale update to be rejected")
        } catch {
            XCTAssertTrue(error is RealmDiscoveryConnectionChanged)
        }
        XCTAssertTrue(emitted.isEmpty)
    }

    func testCompletedDiscoveryReplyRetainsApplicationMetadata() async throws {
        let registry = RealmServiceBindings()
        let discoveryTabId = UUID()
        let sourceTabId = UUID()
        let realm = "acme@example.com"
        let packages = [
            RealmPackageInfo(
                reference: "front",
                href: "https://cdn.example/front.actr",
                sha256: String(repeating: "a", count: 64),
                actrType: "example.test/front@1.0.0",
                displayName: "Chat",
                dependencies: [RealmDependencyInfo(alias: "primary", targetPackage: "service")],
                localPath: nil
            ),
            RealmPackageInfo(
                reference: "service",
                href: "https://cdn.example/service.actr",
                sha256: String(repeating: "b", count: 64),
                actrType: "example.test/service@1.0.0",
                displayName: "AI Assistant",
                dependencies: [],
                localPath: nil
            ),
        ]
        let profile = AppProfileInfo(
            realmName: realm,
            applicationTemplateId: "safe-chat",
            displayName: "Safe Chat",
            status: "active",
            sequence: 7,
            primaryPackage: "service",
            frontPackage: "front",
            packages: packages,
            packageHref: packages[0].href,
            packageSha256: packages[0].sha256,
            packageType: packages[0].actrType,
            serviceHref: packages[1].href,
            serviceSha256: packages[1].sha256,
            serviceType: packages[1].actrType,
            issuerUrl: "https://issuer.example",
            providerId: "provider.example",
            verifier: nil
        )
        let binding = try RealmServiceBinding.makeForDiscoveryTesting(
            profile: profile, tabId: sourceTabId.uuidString
        )
        registry.openTabs = {
            [
                Tab(id: discoveryTabId, title: "Discovery", systemTabType: .actrDiscovery),
                Tab(id: sourceTabId, title: "Safe Chat"),
            ]
        }
        registry.attach(binding, to: sourceTabId)
        defer { registry.remove(sourceTabId) }

        var progressSnapshots: [RealmDiscoverySnapshot] = []
        let requestId = UUID()
        let reply = try await registry.discoveryReply(
            for: RealmDiscoveryRequest(
                id: requestId,
                operation: .discover(sourceTabId: sourceTabId, sourceBindingId: binding.id)
            ),
            from: discoveryTabId
        ) { update in
            if case .profile(let snapshot) = update {
                progressSnapshots.append(snapshot)
            }
        }

        let progressApp = try XCTUnwrap(progressSnapshots.first?.app)
        XCTAssertEqual(progressApp.applicationTemplateId, "safe-chat")
        XCTAssertEqual(progressApp.displayName, "Safe Chat")

        guard case .snapshot(let completed) = reply.payload else {
            return XCTFail("Expected a completed snapshot reply, got \(reply.payload)")
        }
        XCTAssertEqual(completed.discoveryId, requestId)
        XCTAssertEqual(completed.app, progressApp)
        XCTAssertEqual(completed.app?.applicationTemplateId, "safe-chat")
        XCTAssertEqual(completed.app?.displayName, "Safe Chat")
        XCTAssertEqual(completed.app?.providerId, "provider.example")
        XCTAssertEqual(completed.app?.profileSequence, "7")
        XCTAssertEqual(completed.packages.map(\.displayName), ["Chat", "AI Assistant"])
    }

    // MARK: - DTO contract

    private let encoder: JSONEncoder = {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        return encoder
    }()

    func testSnapshotRoundTrip() throws {
        let snapshot = RealmDiscoverySnapshot(
            realm: "acme@example.com",
            frontPackage: "front/reference",
            primaryPackage: "primary/reference",
            packages: [
                RealmDiscoveryPackage(
                    reference: "pkg/reference",
                    actrType: "pub/app@1.0.0",
                    dependencies: [RealmDiscoveryDependency(alias: "db", targetPackage: "db/pkg")],
                    displayName: "Chat"
                )
            ],
            connection: RealmDiscoveryConnection(frontId: "ff.acme@example.com", serviceId: "01.acme@example.com", kind: .rpc),
            instances: [RealmDiscoveryInstances(actrType: "pub/app@1.0.0", actrIds: ["01.acme@example.com"], limitReached: true)],
            discoveryId: UUID(),
            app: RealmDiscoveryApp(
                displayName: "Safe Chat",
                providerId: "provider.example",
                profileSequence: "7",
                verifierUrl: "https://verifier.example",
                applicationTemplateId: "safe-chat"
            )
        )

        let decoded = try JSONDecoder().decode(
            RealmDiscoverySnapshot.self, from: encoder.encode(snapshot)
        )
        XCTAssertEqual(decoded, snapshot)
        XCTAssertEqual(decoded.app?.applicationTemplateId, "safe-chat")
        XCTAssertEqual(decoded.app?.displayName, "Safe Chat")
        XCTAssertEqual(decoded.packages.first?.displayName, "Chat")
    }

    func testConnectionAndInstancesRoundTrip() throws {
        let connection = RealmDiscoveryConnection(frontId: "aa.r", serviceId: "bb.r", kind: .attach)
        XCTAssertEqual(
            try JSONDecoder().decode(RealmDiscoveryConnection.self, from: encoder.encode(connection)),
            connection
        )

        let instances = RealmDiscoveryInstances(
            actrType: "pub/app@1.0.0", actrIds: ["bb.r"], limitReached: false, errorMessage: "boom"
        )
        XCTAssertEqual(
            try JSONDecoder().decode(RealmDiscoveryInstances.self, from: encoder.encode(instances)),
            instances
        )
    }

    func testAssuranceReviewRoundTrip() throws {
        let scope = RealmDiscoveryAssuranceScope(
            tabId: UUID(), sourceTabId: UUID(), sourceBindingId: UUID(), discoveryId: UUID()
        )
        let review = RealmDiscoveryAssuranceReview(
            source: scope,
            reviewId: UUID(),
            application: RealmDiscoveryApplicationHealth(unavailableCode: "VERIFIER_NOT_CONFIGURED"),
            rows: [
                RealmDiscoveryActrHealth(
                    actrId: "01.acme@example.com",
                    stateDigestHex: "abc123",
                    status: "PRECHECK_CONTROLLED",
                    findings: [RealmDiscoveryAssuranceFinding(code: "UNVERIFIED_HOST_EVIDENCE", result: "PRECHECK_CONTROLLED", capabilityId: nil)],
                    unavailableCode: nil,
                    validUntilMs: 1_000
                )
            ]
        )

        let decoded = try JSONDecoder().decode(
            RealmDiscoveryAssuranceReview.self, from: encoder.encode(review)
        )
        XCTAssertEqual(decoded.source, review.source)
        XCTAssertEqual(decoded.reviewId, review.reviewId)
        XCTAssertEqual(decoded.application?.status, "UNKNOWN")
        XCTAssertEqual(decoded.application?.unavailableCode, "VERIFIER_NOT_CONFIGURED")
        XCTAssertNil(decoded.application?.validUntilMs)
        XCTAssertEqual(decoded.rows.count, 1)
        XCTAssertEqual(decoded.rows.first?.status, "PRECHECK_CONTROLLED")
    }

    func testAssuranceDetailRoundTrip() throws {
        let detail = RealmDiscoveryAssuranceDetail(
            reviewId: UUID(),
            evidence: RealmDiscoveryAssuranceEvidence(
                actrId: "01.acme@example.com",
                stateDigestHex: "abc123",
                verifierUrl: "https://verifier.example",
                expiresAtMs: 42,
                findings: [RealmDiscoveryAssuranceFinding(code: "POSSIBLE_EGRESS", result: "UNCONTROLLED", capabilityId: "net.https")],
                workloadProfile: "profile",
                workloadVersion: "1",
                requestedCapabilities: [.init(id: "net.https", optional: true)],
                components: ["component"]
            )
        )

        let decoded = try JSONDecoder().decode(
            RealmDiscoveryAssuranceDetail.self, from: encoder.encode(detail)
        )
        XCTAssertEqual(decoded.reviewId, detail.reviewId)
        XCTAssertEqual(decoded.evidence.actrId, detail.evidence.actrId)
        XCTAssertEqual(decoded.evidence.requestedCapabilities.first?.id, "net.https")
    }

    func testFailurePayloadRoundTrip() throws {
        let reply = RealmDiscoveryReply(
            id: UUID(),
            payload: .failure(RealmServiceFailure(code: "discovery_service_changed", message: "changed"))
        )
        let decoded = try JSONDecoder().decode(RealmDiscoveryReply.self, from: encoder.encode(reply))
        XCTAssertEqual(decoded.id, reply.id)
        guard case .failure(let failure) = decoded.payload else {
            return XCTFail("Expected a failure payload")
        }
        XCTAssertEqual(failure.code, "discovery_service_changed")
        XCTAssertEqual(failure.message, "changed")
    }

    @MainActor
    func testTargetedDiscoveryAddressValidationAndRoundTrip() throws {
        let sourceA = Tab(
            id: UUID(),
            title: "Realm A",
            url: URL(string: "actr://example.test/app-a")
        )
        let sourceB = Tab(
            id: UUID(),
            title: "Realm B",
            url: URL(string: "actr://example.test/app-b")
        )
        let navTab = Tab(id: UUID(), title: "New Tab")

        // Valid forms: bare discovery and discovery with a valid UUID suffix.
        let bareURL = try XCTUnwrap(URL(string: "about:actr-discovery"))
        XCTAssertEqual(SystemTabType.from(url: bareURL), .actrDiscovery)
        XCTAssertNil(SystemTabType.discoverySource(in: bareURL))

        let targetedString = "about:actr-discovery/\(sourceB.id.uuidString)"
        let targetedURL = try XCTUnwrap(URL(string: targetedString))
        XCTAssertEqual(SystemTabType.from(url: targetedURL), .actrDiscovery)
        XCTAssertEqual(SystemTabType.discoverySource(in: targetedURL), sourceB.id)

        // Invalid suffixes must be rejected rather than parsed as bare Discovery.
        XCTAssertNil(SystemTabType.from(input: "about:actr-discovery/"))
        XCTAssertNil(SystemTabType.from(input: "about:actr-discovery/bad"))
        XCTAssertNil(SystemTabType.from(input: "about:actr-discovery/\(sourceB.id.uuidString)/extra"))

        // Round-trip through submitAddress and history replay with two source tabs:
        // losing the targeted UUID would make the selection ambiguous between sourceA and sourceB.
        let vm = BrowserViewModel()
        vm.tabs = [sourceA, sourceB, navTab]
        vm.currentTabId = navTab.id

        vm.submitAddress(targetedString)
        XCTAssertEqual(vm.currentTab?.systemTabType, .actrDiscovery)
        XCTAssertEqual(vm.currentTab?.url, targetedURL)
        XCTAssertEqual(SystemTabType.discoverySource(in: vm.currentTab?.url), sourceB.id)
        XCTAssertNotEqual(SystemTabType.discoverySource(in: vm.currentTab?.url), sourceA.id)

        // Navigate away and replay back through tab history.
        vm.submitAddress("about:bookmarks")
        XCTAssertEqual(vm.currentTab?.systemTabType, .bookmarks)
        XCTAssertEqual(vm.currentTab?.url, SystemTabType.bookmarks.aboutURL)

        vm.goBack()
        XCTAssertEqual(vm.currentTab?.systemTabType, .actrDiscovery)
        XCTAssertEqual(vm.currentTab?.url, targetedURL)
        XCTAssertEqual(SystemTabType.discoverySource(in: vm.currentTab?.url), sourceB.id)
    }

    // MARK: - Assurance & Active Downstream Dependencies

    private func makeAssurance(
        _ front: String,
        _ service: String,
        until: UInt64 = 100,
        ids: Set<String> = [],
        complete: Bool = true
    ) throws -> RealmAssurance {
        let serviceUntil = max(until, 200)
        let dependencyUntil = max(until, 300)
        let json = """
        {"application":{"status":"UNKNOWN"},"rows":[
          {"actrId":"front","status":"\(front)","stateDigestHex":"a","validUntilMs":\(until),"findings":[]},
          {"actrId":"service","status":"\(service)","stateDigestHex":"b","validUntilMs":\(serviceUntil),"findings":[]},
          {"actrId":"dependency","status":"UNCONTROLLED","stateDigestHex":"c","validUntilMs":\(dependencyUntil),"findings":[]}
        ]}
        """
        return try RealmAssurance(
            json: json, front: "front", service: "service", dependencies: ids, complete: complete
        )
    }

    func testBadgeFollowsActiveDependencies() throws {
        let edges = [["front", "service"], ["service", "search"], ["search", "service"], ["idle", "other"]]
        XCTAssertEqual(RealmAssurance.reachable("front@1", edges), ["front", "service", "search"])
        XCTAssertFalse(RealmAssurance.reachable("front@1", [edges[0]]).contains("search"))

        let active = try makeAssurance("UNKNOWN", "CONTROLLED", ids: ["dependency"])
        XCTAssertEqual(active.state(at: 0), .danger)
        XCTAssertEqual(active.state(at: 300), .unknown)
        XCTAssertEqual(try makeAssurance("CONTROLLED", "CONTROLLED", ids: ["missing"]).state(at: 0), .unknown)
        XCTAssertEqual(try makeAssurance("CONTROLLED", "CONTROLLED", complete: false).state(at: 0), .unknown)
    }

    func testInactiveDependenciesDoNotAffectBadge() throws {
        XCTAssertEqual(try makeAssurance("CONTROLLED", "CONTROLLED").state(at: 0), .trusted)
        XCTAssertEqual(try makeAssurance("PRECHECK_CONTROLLED", "CONTROLLED").state(at: 0), .fair)
        XCTAssertEqual(try makeAssurance("CONTROLLED", "UNKNOWN").state(at: 0), .unknown)
        XCTAssertEqual(try makeAssurance("UNCONTROLLED", "CONTROLLED").state(at: 0), .danger)
        XCTAssertEqual(try makeAssurance("CONTROLLED", "CONTROLLED", until: 50).state(at: 50), .unknown)
    }

    func testAssuranceMonitorInvalidatesAndRefreshesOnTopologyChange() async throws {
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        let danger = try makeAssurance("UNKNOWN", "CONTROLLED", until: now + 60_000, ids: ["dependency"])
        let trusted = try makeAssurance("CONTROLLED", "CONTROLLED", until: now + 60_000)
        var responses = [danger, trusted]
        let (stream, continuation) = AsyncStream<TabSecurityState>.makeStream()
        var iterator = stream.makeAsyncIterator()

        let monitor = RealmAssuranceMonitor(
            query: {
                responses.isEmpty ? trusted : responses.removeFirst()
            },
            badge: { state in
                continuation.yield(state)
            }
        )
        defer {
            monitor.stop()
            continuation.finish()
        }

        monitor.refresh()
        let first = await iterator.next()
        XCTAssertEqual(first, .danger)

        monitor.topologyChanged()
        let invalidated = await iterator.next()
        let refreshed = await iterator.next()
        XCTAssertEqual(invalidated, .unknown)
        XCTAssertEqual(refreshed, .trusted)
    }

    func testAssuranceMonitorReconnectDoesNotBlankBadgeToUnknown() async throws {
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        let danger = try makeAssurance("UNCONTROLLED", "CONTROLLED", until: now + 60_000)
        let events = AsyncStream<Bool>.makeStream()
        let updates = AsyncStream<TabSecurityState>.makeStream()
        var iterator = updates.stream.makeAsyncIterator()

        let monitor = RealmAssuranceMonitor(
            query: { danger },
            badge: { state in updates.continuation.yield(state) }
        )
        defer {
            monitor.stop()
            events.continuation.finish()
            updates.continuation.finish()
        }

        monitor.observe(events.stream)
        events.continuation.yield(true)
        let first = await iterator.next()
        XCTAssertEqual(first, .danger)

        // A live reconnect (`true`) should re-query without flashing `.unknown`.
        events.continuation.yield(true)
        let afterReconnect = await iterator.next()
        XCTAssertEqual(afterReconnect, .danger)

        // Disconnection (`false`) must still clear the badge to `.unknown`.
        events.continuation.yield(false)
        let afterDisconnect = await iterator.next()
        XCTAssertEqual(afterDisconnect, .unknown)
    }

    func testAssuranceMonitorPollsBeforeShortExpiry() async throws {
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        let shortLived = try makeAssurance("CONTROLLED", "CONTROLLED", until: now + 300)
        let longLived = try makeAssurance("CONTROLLED", "CONTROLLED", until: now + 60_000)
        var calls = 0
        var seen: [TabSecurityState] = []
        let secondPollDone = expectation(description: "proactive refresh before short expiry")

        let monitor = RealmAssuranceMonitor(
            query: {
                calls += 1
                if calls == 1 { return shortLived }
                if calls == 2 { secondPollDone.fulfill() }
                return longLived
            },
            badge: { state in seen.append(state) }
        )
        defer { monitor.stop() }

        monitor.refresh()
        await fulfillment(of: [secondPollDone], timeout: 2.0)
        XCTAssertFalse(seen.contains(.unknown), "Expected proactive refresh before expiry without dropping to .unknown, got \(seen)")
        XCTAssertEqual(seen.last, .trusted)
    }

    func testPhoneSecurityBadgeStabilizerSuppressesTransientUnknown() async throws {
        let stabilizer = PhoneSecurityBadgeStabilizer(unknownGraceDuration: .milliseconds(120))
        let tabA = UUID()
        let tabB = UUID()
        let urlA = URL(string: "actr://example.test/app-a")!
        let urlB = URL(string: "actr://example.test/app-b")!
        let sourceA = PhoneSecurityBadgeStabilizer.SourceKey(tabId: tabA, url: urlA)
        let sourceB = PhoneSecurityBadgeStabilizer.SourceKey(tabId: tabB, url: urlB)

        stabilizer.update(source: sourceA, state: .danger)
        XCTAssertEqual(stabilizer.displayedState(for: sourceA, liveState: .danger), .danger)

        // Transient `.unknown` followed quickly by `.danger` must not flicker.
        stabilizer.update(source: sourceA, state: .unknown)
        XCTAssertEqual(stabilizer.displayedState(for: sourceA, liveState: .unknown), .danger)
        try await Task.sleep(for: .milliseconds(40))
        stabilizer.update(source: sourceA, state: .danger)
        XCTAssertEqual(stabilizer.displayedState(for: sourceA, liveState: .danger), .danger)

        // Sustained `.unknown` clears once the grace window elapses.
        stabilizer.update(source: sourceA, state: .unknown)
        try await Task.sleep(for: .milliseconds(180))
        XCTAssertEqual(stabilizer.displayedState(for: sourceA, liveState: .unknown), .unknown)

        // Switching tabs applies the new tab's state immediately.
        stabilizer.update(source: sourceA, state: .trusted)
        XCTAssertEqual(stabilizer.displayedState(for: sourceA, liveState: .trusted), .trusted)
        stabilizer.update(source: sourceB, state: .unknown)
        XCTAssertEqual(stabilizer.displayedState(for: sourceB, liveState: .unknown), .unknown)
    }

    func testStabilizerSameTabAppSwitchAppliesImmediately() {
        let stabilizer = PhoneSecurityBadgeStabilizer(unknownGraceDuration: .milliseconds(500))
        let tabA = UUID()
        let url1 = URL(string: "actr://example.test/app-1")!
        let url2 = URL(string: "actr://example.test/app-2")!
        let binding1 = UUID()
        let binding2 = UUID()

        let app1 = PhoneSecurityBadgeStabilizer.SourceKey(tabId: tabA, url: url1, bindingId: binding1)
        let app2BeforeAttach = PhoneSecurityBadgeStabilizer.SourceKey(tabId: tabA, url: url2, bindingId: binding1)
        let app2AfterAttach = PhoneSecurityBadgeStabilizer.SourceKey(tabId: tabA, url: url2, bindingId: binding2)

        stabilizer.update(source: app1, state: .danger)
        XCTAssertEqual(stabilizer.displayedState(for: app1, liveState: .danger), .danger)

        // Even if the URL update lands before the new binding attaches (delivering the
        // old badge once under url2), attaching binding2 resets to `.unknown` immediately.
        stabilizer.update(source: app2BeforeAttach, state: .danger)
        stabilizer.update(source: app2AfterAttach, state: .unknown)
        XCTAssertEqual(stabilizer.displayedState(for: app2AfterAttach, liveState: .unknown), .unknown)
    }

    private func blockCurrentThread(for seconds: TimeInterval) {
        Thread.sleep(forTimeInterval: seconds)
    }

    func testStabilizerCancelledGraceTaskDoesNotOverwriteResolvedState() async throws {
        let stabilizer = PhoneSecurityBadgeStabilizer(unknownGraceDuration: .milliseconds(25))
        let source = PhoneSecurityBadgeStabilizer.SourceKey(
            tabId: UUID(),
            url: URL(string: "actr://example.test/app-a")!,
            bindingId: UUID()
        )

        stabilizer.update(source: source, state: .danger)
        stabilizer.update(source: source, state: .unknown)

        // Yield briefly so the grace task actually enters `Task.sleep` before we
        // block the main actor past its deadline.
        try await Task.sleep(for: .milliseconds(5))
        blockCurrentThread(for: 0.05)

        stabilizer.update(source: source, state: .danger)
        await Task.yield()
        try await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(stabilizer.displayedState(for: source, liveState: .danger), .danger)
    }

    func testDiscoveryTabPayloadIncludesInitialSource() {
        let source = RealmDiscoveryTab(
            tabId: UUID(),
            bindingId: UUID(),
            title: "Selected App",
            realm: "app@example.com",
            initialSource: true
        )
        let other = RealmDiscoveryTab(
            tabId: UUID(),
            bindingId: UUID(),
            title: "Other App",
            realm: "other@example.com",
            initialSource: false
        )

        let sourcePayload = RealmService.discoveryTabPayload(source)
        XCTAssertEqual(sourcePayload["tabId"] as? String, source.tabId.uuidString)
        XCTAssertEqual(sourcePayload["bindingId"] as? String, source.bindingId.uuidString)
        XCTAssertEqual(sourcePayload["title"] as? String, source.title)
        XCTAssertEqual(sourcePayload["realm"] as? String, source.realm)
        XCTAssertEqual(sourcePayload["initialSource"] as? Bool, true)

        let otherPayload = RealmService.discoveryTabPayload(other)
        XCTAssertEqual(otherPayload["initialSource"] as? Bool, false)
    }

    private final class StubDiscoverySourceBinding: RealmServiceBindingHandle, @unchecked Sendable {
        let id = UUID()
        private let response: Data

        init(response: String) {
            self.response = Data(response.utf8)
        }

        func call(_ request: RealmServiceCall) async throws -> Data { response }
        func subscribe(events: [String], generation: UInt64) async throws {}
        func suspendEvents(ifGeneration generation: UInt64) async {}
        func stop() async {}
    }

    func testOpenDiscoveryTargetsSourceAndReusesExistingDiscoveryTab() async throws {
        let vm = BrowserViewModel()
        let firstSource = Tab(
            id: UUID(),
            title: "First App",
            url: try XCTUnwrap(URL(string: "actr://example.test/first"))
        )
        let secondSource = Tab(
            id: UUID(),
            title: "Second App",
            url: try XCTUnwrap(URL(string: "actr://example.test/second"))
        )
        vm.tabs = [firstSource, secondSource]
        vm.currentTabId = firstSource.id

        let firstBinding = StubDiscoverySourceBinding(response: "first-live")
        let secondBinding = StubDiscoverySourceBinding(response: "second-live")
        RealmServiceBindings.shared.attach(firstBinding, to: firstSource.id, windowId: vm.windowId)
        RealmServiceBindings.shared.attach(secondBinding, to: secondSource.id, windowId: vm.windowId)
        defer {
            RealmServiceBindings.shared.remove(firstSource.id, windowId: vm.windowId)
            RealmServiceBindings.shared.remove(secondSource.id, windowId: vm.windowId)
        }

        // First tap opens an ACTR Discovery tab targeting the first source.
        vm.openDiscovery(for: firstSource.id)
        let firstDiscovery = try XCTUnwrap(vm.currentTab)
        let initialNonce = firstDiscovery.reloadNonce
        XCTAssertNotEqual(firstDiscovery.id, firstSource.id)
        XCTAssertEqual(firstDiscovery.systemTabType, .actrDiscovery)
        XCTAssertEqual(
            firstDiscovery.url?.absoluteString,
            "about:actr-discovery/\(firstSource.id.uuidString)"
        )
        XCTAssertEqual(SystemTabType.discoverySource(in: firstDiscovery.url), firstSource.id)
        let tabCountAfterFirstOpen = vm.tabs.count

        // Subsequent tap from another ACTR tab reuses the existing discovery tab
        // instead of creating a duplicate, and retargets it to the new source.
        vm.switchToTab(id: secondSource.id)
        vm.openDiscovery(for: secondSource.id)
        let reusedDiscovery = try XCTUnwrap(vm.currentTab)
        XCTAssertEqual(vm.tabs.count, tabCountAfterFirstOpen)
        XCTAssertEqual(reusedDiscovery.id, firstDiscovery.id)
        XCTAssertEqual(reusedDiscovery.systemTabType, .actrDiscovery)
        XCTAssertEqual(
            reusedDiscovery.url?.absoluteString,
            "about:actr-discovery/\(secondSource.id.uuidString)"
        )
        XCTAssertEqual(SystemTabType.discoverySource(in: reusedDiscovery.url), secondSource.id)
        XCTAssertGreaterThan(reusedDiscovery.reloadNonce, initialNonce)

        // Both source tabs must retain their live Realm service bindings.
        let probe = RealmServiceCall(route: "ping", payload: Data(), timeoutMs: 1_000)
        let firstReply = try await RealmServiceBindings.shared.call(probe, tabId: firstSource.id, windowId: vm.windowId)
        let secondReply = try await RealmServiceBindings.shared.call(probe, tabId: secondSource.id, windowId: vm.windowId)
        XCTAssertEqual(String(data: firstReply, encoding: .utf8), "first-live")
        XCTAssertEqual(String(data: secondReply, encoding: .utf8), "second-live")
    }

    func testOpenDiscoveryScopesReuseAndCreationToTabGroup() throws {
        let vm = BrowserViewModel()
        let groupA = TabGroup(name: "Group A", color: .blue)
        let groupB = TabGroup(name: "Group B", color: .green)
        vm.tabGroups = [groupA, groupB]

        let sourceInGroupA = Tab(
            id: UUID(),
            title: "App A",
            url: try XCTUnwrap(URL(string: "actr://example.test/a")),
            groupId: groupA.id
        )
        let sourceInGroupB = Tab(
            id: UUID(),
            title: "App B",
            url: try XCTUnwrap(URL(string: "actr://example.test/b")),
            groupId: groupB.id
        )
        vm.tabs = [sourceInGroupA, sourceInGroupB]
        vm.currentTabId = sourceInGroupA.id

        vm.openDiscovery(for: sourceInGroupA.id)
        let discoveryInGroupA = try XCTUnwrap(vm.currentTab)
        XCTAssertEqual(discoveryInGroupA.systemTabType, .actrDiscovery)
        XCTAssertEqual(discoveryInGroupA.groupId, groupA.id)

        // Opening discovery from Group B creates a discovery tab in Group B
        // instead of retargeting Group A's discovery tab.
        vm.switchToTab(id: sourceInGroupB.id)
        vm.openDiscovery(for: sourceInGroupB.id)
        let discoveryInGroupB = try XCTUnwrap(vm.currentTab)
        XCTAssertNotEqual(discoveryInGroupB.id, discoveryInGroupA.id)
        XCTAssertEqual(discoveryInGroupB.systemTabType, .actrDiscovery)
        XCTAssertEqual(discoveryInGroupB.groupId, groupB.id)
        XCTAssertEqual(SystemTabType.discoverySource(in: discoveryInGroupB.url), sourceInGroupB.id)
        XCTAssertEqual(
            SystemTabType.discoverySource(in: vm.tabs.first(where: { $0.id == discoveryInGroupA.id })?.url),
            sourceInGroupA.id
        )
    }
}
