import ActrBindings
import ActriumCore
import ActriumIPC
import Foundation
import os
import Testing
@testable import Actrium

struct RealmDiscoveryTests {
    @MainActor
    @Test func listsRealmTabsAcrossWindowsAndRejectsClosedSources() async throws {
        let firstWindow = BrowserViewModel()
        let secondWindow = BrowserViewModel()
        var discovery = Tab(title: "ACTR Discovery", systemTabType: .actrDiscovery)
        let firstSource = Tab(title: "First Front")
        let secondSource = Tab(title: "Second Front")
        let closedSource = Tab(title: "Closed Front")
        discovery.url = URL(string: "about:actr-discovery/\(secondSource.id)")
        firstWindow.tabs = [discovery, firstSource, Tab(title: "Unbound")]
        secondWindow.tabs = [secondSource]

        let bindings = RealmServiceBindings()
        bindings.openTabs = { firstWindow.tabs + secondWindow.tabs }
        for tab in [firstSource, secondSource, closedSource] {
            bindings.attach(try makeBinding(), to: tab.id)
        }

        let list = try await send(.listTabs, from: discovery.id, to: bindings)
        guard case .tabs(let sources) = list else { Issue.record("Expected source tabs"); return }
        #expect(sources.map(\.tabId) == [firstSource.id, secondSource.id])
        #expect(sources.map(\.title) == ["First Front", "Second Front"])
        #expect(sources.map(\.realm) == ["demo@example.test", "demo@example.test"])

        #expect(sources.map(\.initialSource) == [false, true])
        secondWindow.tabs = []
        let second = try #require(sources.first(where: { $0.tabId == secondSource.id }))
        let selection = try await send(
            .discover(sourceTabId: second.tabId, sourceBindingId: second.bindingId), from: discovery.id, to: bindings
        )
        guard case .failure(let failure) = selection else { Issue.record("Expected a closed source failure"); return }
        #expect(failure.message == "The source application tab is no longer available.")

        let unauthorized = try await send(.listTabs, from: firstSource.id, to: bindings)
        guard case .failure = unauthorized else { Issue.record("Expected a non-Discovery tab to be rejected"); return }
    }

    @MainActor
    @Test func rejectsSelectionWhenTheTabSwitchesRealmsBeforeDiscovery() async throws {
        let window = BrowserViewModel()
        let discovery = Tab(title: "ACTR Discovery", systemTabType: .actrDiscovery)
        let tab = Tab(title: "First Front")
        window.tabs = [discovery, tab]
        let bindings = RealmServiceBindings()
        bindings.openTabs = { window.tabs }
        let original = try makeBinding()
        bindings.attach(original, to: tab.id)

        let list = try await send(.listTabs, from: discovery.id, to: bindings)
        guard case .tabs(let sources) = list else {
            Issue.record("Expected source tabs")
            return
        }
        let selection = try #require(sources.first)
        let originalId = await original.id
        #expect(selection.bindingId == originalId)
        #expect(selection.realm == "demo@example.test")

        let replacement = try makeBinding(realm: "other@example.test")
        // Keep a stale request from opening a network connection if it reaches the replacement.
        await replacement.stop()
        window.tabs[1].title = "Second Front"
        bindings.attach(replacement, to: tab.id)
        let response = try await send(
            .discover(sourceTabId: selection.tabId, sourceBindingId: selection.bindingId),
            from: discovery.id, to: bindings
        ) { _ in
            Issue.record("A stale selection must not publish another Realm's graph")
        }
        guard case .failure(let failure) = response else {
            Issue.record("Expected a stale selection failure")
            return
        }
        #expect(failure.message == "The application changed. Return to Application Tabs and select it again.")

        let refreshed = try await send(.listTabs, from: discovery.id, to: bindings)
        guard case .tabs(let currentSources) = refreshed else {
            Issue.record("Expected refreshed source tabs")
            return
        }
        let current = try #require(currentSources.first)
        #expect(current.tabId == selection.tabId)
        #expect(current.bindingId != selection.bindingId)
        #expect(current.realm == "other@example.test")
    }

    @MainActor
    @Test func publishesTheProfileInTheDiscoveryReplyStream() async throws {
        let discovery = Tab(title: "ACTR Discovery", systemTabType: .actrDiscovery)
        let tab = Tab(title: "Front")
        let binding = try makeBinding()
        let bindings = RealmServiceBindings()
        bindings.openTabs = { [discovery, tab] }
        bindings.attach(binding, to: tab.id)

        var receivedProfile = false
        let response = try await send(
            .discover(sourceTabId: tab.id, sourceBindingId: await binding.id), from: discovery.id, to: bindings
        ) { payload in
            if case .progress(.profile(let graph)) = payload {
                receivedProfile = true
                #expect(graph.realm == "demo@example.test")
                #expect(graph.connection == nil)
            }
            // Stop before the request would start a real Realm connection.
            throw RealmServiceError(message: "Stopped after profile")
        }
        #expect(receivedProfile)
        guard case .failure(let failure) = response else {
            Issue.record("Expected a terminal failure reply")
            return
        }
        #expect(failure.message == "Stopped after profile")
    }

    @MainActor
    @Test func reentryStillRefreshesDiscoveryAfterBindingReplacement() async throws {
        let page = Tab(title: "Discovery", systemTabType: .actrDiscovery)
        let source = Tab(title: "Front")
        let other = Tab(title: "Other")
        let bindings = RealmServiceBindings()
        bindings.openTabs = { [page, source, other] }
        let binding = try makeBinding()
        bindings.attach(binding, to: source.id)
        bindings.attach(try makeBinding(), to: other.id)
        var events: [UUID] = []
        bindings.discoveryRefreshHandler = { tabId, changed in
            #expect(tabId == page.id)
            events.append(changed)
        }
        _ = try await send(
            .discover(sourceTabId: source.id, sourceBindingId: await binding.id), from: page.id, to: bindings
        ) { _ in throw RealmServiceError(message: "Stop before connecting") }
        bindings.remove(other.id)
        bindings.discoveryReentered(page.id)
        bindings.attach(try makeBinding(), to: source.id)
        bindings.discoveryReentered(page.id)
        #expect(events == [page.id, source.id, page.id])
        bindings.remove(source.id)
    }

    @MainActor
    private func send(
        _ operation: RealmDiscoveryRequest.Operation, from tabId: UUID, to bindings: RealmServiceBindings,
        publish: @escaping @MainActor (RealmDiscoveryReply.Payload) throws -> Void = { _ in }
    ) async throws -> RealmDiscoveryReply.Payload {
        let request = RealmDiscoveryRequest(id: UUID(), operation: operation)
        let data = try JSONEncoder().encode(request)
        let response = try await bindings.discoveryReply(
            to: String(decoding: data, as: UTF8.self), from: tabId
        ) { json, terminal, validate in
            try validate()
            let update = try JSONDecoder().decode(RealmDiscoveryReply.self, from: Data(json.utf8))
            #expect(update.id == request.id)
            if case .progress = update.payload {
                #expect(!terminal)
                try publish(update.payload)
            } else if case .failure = update.payload {
                #expect(terminal)
            }
        }
        let reply = try JSONDecoder().decode(RealmDiscoveryReply.self, from: Data(response.utf8))
        #expect(reply.id == request.id)
        return reply.payload
    }

    private func makeBinding(realm: String = "demo@example.test") throws -> RealmServiceBinding {
        let profile = profile(dependencies: [], realm: realm)
        let body = Data(#"{"provider":{"signaling":[{"url":"wss://example.test","priority":0}],"ice":[]}}"#.utf8)
        return try RealmServiceBinding(
            profile: profile, verifiedProfileBody: body, front: Data(),
            metadata: ActriumSessionMetadata(
                program: ProgramRelease(publisher: "example.test", name: "service", version: "1.0.0"),
                packageDigest: Data(), guestDigest: Data(), protocolFingerprint: Data(),
                runtime: ActriumRuntime(actriumVersion: "1.0.0", frontHostApi: "1.0", keelApi: "1.0"),
                programCapabilities: [], routes: []
            ),
            trustedFrontKey: Data(), capabilitiesJSON: #"{"hostModules":{}}"#, permissions: []
        )
    }

    @Test func keepsEveryProfilePackageAndLooksUpEachExactTypeOnce() async throws {
        let realm = "demo@example.test"
        let lookup = FrontLookup(realm: realm)
        let updates = DiscoveryUpdates()
        let profile = profile(dependencies: [
            .init(alias: "worker", targetPackage: "worker"),
            .init(alias: "cache", targetPackage: "cache"),
            .init(alias: "blocked", targetPackage: "blocked"),
            .init(alias: "warm-worker", targetPackage: "worker"),
        ])

        let result = try await RealmServiceBinding.discoverySnapshot(in: profile, publish: { update, _ in
            await updates.record(update)
        }) {
            RealmServiceBinding.DiscoveryConnection(
                front: ActrId(realm: realm, serialNumber: 1), service: ActrId(realm: realm, serialNumber: 2),
                kind: .attach, prepareService: { _ in }, lookup: { try await lookup.discover($0) }, validate: {}
            )
        }
        let snapshot = result.snapshot
        let results = Dictionary(uniqueKeysWithValues: snapshot.instances.map { ($0.actrType, $0) })
        #expect(snapshot.app?.displayName == profile.displayName)
        #expect(snapshot.app?.applicationTemplateId == profile.applicationTemplateId)
        #expect(snapshot.app?.providerId == profile.providerId)
        #expect(snapshot.app?.profileSequence == String(profile.sequence))
        #expect(snapshot.app?.verifierUrl == profile.verifier?.url)
        #expect(snapshot.packages.count == 6)
        #expect(snapshot.packages.first { $0.reference == "worker" }?.dependencies == [
            .init(alias: "nested", targetPackage: "nested"),
        ])
        #expect(results["example.test/worker@1.0.0"]?.actrIds == ["2a.\(realm)", "2b.\(realm)"])
        #expect(results["example.test/nested@1.0.0"]?.actrIds == ["2c.\(realm)"])
        #expect(results["example.test/cache@1.0.0"]?.actrIds == [])
        #expect(results["example.test/blocked@1.0.0"]?.errorMessage != nil)
        let requests = await lookup.requests
        #expect(requests.sorted() == ["blocked", "cache", "front", "nested", "service", "worker"])
        let batches = await updates.values.compactMap { update -> RealmDiscoveryInstances? in
            guard case .instances(let instances) = update else { return nil }
            return instances
        }
        #expect(batches.sorted { $0.actrType < $1.actrType } == snapshot.instances)

        let encoded = try JSONEncoder().encode(snapshot)
        #expect(try JSONDecoder().decode(RealmDiscoverySnapshot.self, from: encoded) == snapshot)
    }

    @Test func nextTabRoundRecoversOnlyFailedAndEmptyLookupsWithoutReconnecting() async throws {
        let profile = profile(dependencies: [.init(alias: "worker", targetPackage: "worker")])
        let realm = profile.realmName
        let attempts = OSAllocatedUnfairLock(initialState: [String: Int]())
        let serials: [String: UInt64] = ["front": 1, "service": 2, "worker": 3, "cache": 4, "nested": 5, "blocked": 6]
        let connection = RealmServiceBinding.DiscoveryConnection(
            front: ActrId(realm: realm, serialNumber: 1), service: ActrId(realm: realm, serialNumber: 2),
            kind: .rpc, prepareService: { _ in }, lookup: { type in
                let attempt = attempts.withLock { counts in
                    counts[type.name, default: 0] += 1
                    return counts[type.name]
                }
                if attempt == 1 {
                    if type.name == "worker" { return [] }
                    if type.name == "cache" { throw URLError(.timedOut) }
                }
                return [ActrId(realm: realm, serialNumber: try #require(serials[type.name]))]
            }, validate: {}
        )
        let first = try await RealmServiceBinding.discoverySnapshot(in: profile, publish: { _, _ in }) { connection }
        #expect(first.snapshot.instances.first { $0.actrType == "example.test/worker@1.0.0" }?.actrIds == [])
        #expect(first.snapshot.instances.first { $0.actrType == "example.test/cache@1.0.0" }?.errorMessage != nil)

        let recovered = try await RealmServiceBinding.refreshMissingInstances(in: first, connection: connection)
        #expect(recovered.snapshot.instances.allSatisfy { $0.errorMessage == nil && !$0.actrIds.isEmpty })
        let result = try await RealmAssurance.query(recovered) { _, _, ids in
            #expect(ids == ["3.\(realm)", "4.\(realm)", "5.\(realm)", "6.\(realm)"])
            return (#"{"application":{"status":"UNKNOWN"},"rows":[]}"#, nil)
        }
        let next = try await RealmServiceBinding.refreshMissingInstances(
            in: try #require(result.discovery), connection: connection
        )
        #expect(next.snapshot == recovered.snapshot)
        #expect(attempts.withLock { $0 } == ["front": 1, "service": 1, "worker": 2, "cache": 2, "nested": 1, "blocked": 1])
    }

    @Test func topologyIncludesIndirectInstancesWithOrWithoutVerifier() async throws {
        let realm = "demo@example.test"
        let verifier = RealmVerifierInfo(
            url: "https://example.test/verifier/v1", publicKey: String(repeating: "11", count: 32),
            policyDigest: String(repeating: "22", count: 32), allowUnboundStreams: true
        )
        for configured in [false, true] {
            let lookup = FrontLookup(realm: realm)
            let profile = profile(dependencies: [.init(alias: "worker", targetPackage: "worker")],
                                  verifier: configured ? verifier : nil)
            let result = try await RealmServiceBinding.discoverySnapshot(in: profile, publish: { _, _ in }) {
                RealmServiceBinding.DiscoveryConnection(
                    front: ActrId(realm: realm, serialNumber: 1), service: ActrId(realm: realm, serialNumber: 2),
                    kind: .rpc, prepareService: { _ in }, lookup: { try await lookup.discover($0) },
                    validate: {}
                )
            }
            let rows = Dictionary(uniqueKeysWithValues: result.snapshot.instances.map { ($0.actrType, $0) })
            let requests = await lookup.requests.sorted()
            #expect(rows["example.test/nested@1.0.0"]?.actrIds == ["2c.\(realm)"])
            #expect(rows["example.test/nested@1.0.0"]?.managedBinding != true)
            #expect(requests == ["blocked", "cache", "front", "nested", "service", "worker"])
        }
    }

    @Test func displaysTheConnectedServiceWhenDiscoveryWouldReturnADifferentService() async throws {
        let realm = "demo@example.test"
        let lookup = FrontLookup(realm: realm)
        let updates = DiscoveryUpdates()
        let profile = profile(dependencies: [.init(alias: "worker", targetPackage: "worker")])
        let result = try await RealmServiceBinding.discoverySnapshot(
            in: profile, publish: { update, _ in await updates.record(update) }
        ) {
            RealmServiceBinding.DiscoveryConnection(
                front: ActrId(realm: realm, serialNumber: 1),
                service: ActrId(realm: realm, serialNumber: 2),
                kind: .rpc,
                prepareService: { target in #expect(target == ActrId(realm: realm, serialNumber: 2)) },
                lookup: { try await lookup.discover($0) },
                validate: {}
            )
        }

        #expect(result.snapshot.connection?.serviceId == "2.\(realm)")
        #expect(result.snapshot.instances.first { $0.actrType == profile.serviceType }?.actrIds == ["3.\(realm)"])
        let progress = await updates.values
        #expect(progress.count == 8)
        #expect(progress.dropFirst().first == .connected(.init(frontId: "1.\(realm)", serviceId: "2.\(realm)", kind: .rpc)))
    }

    @Test func keepsTheProfileWithoutReportingADisconnectedCachedService() async throws {
        let realm = "demo@example.test"
        let service = ActrId(realm: realm, serialNumber: 2)
        let peer = DiscoveryPeer()
        let connection = RealmServiceBinding.DiscoveryConnection(
            front: ActrId(realm: realm, serialNumber: 1), service: service,
            kind: .rpc,
            prepareService: { try await peer.prepare($0) },
            lookup: { _ in [] },
            validate: {}
        )
        let profile = profile(dependencies: [])
        let first = try await RealmServiceBinding.discoverySnapshot(in: profile, publish: { _, _ in }) { connection }
        #expect(first.snapshot.connection?.serviceId == "2.\(realm)")

        await peer.disconnect()
        let updates = DiscoveryUpdates()
        do {
            _ = try await RealmServiceBinding.discoverySnapshot(in: profile, publish: { update, _ in
                await updates.record(update)
            }) {
                connection
            }
            Issue.record("Expected the cached Service check to fail")
        } catch let error as RealmServiceError {
            #expect(error.message == "Service disconnected")
        }
        let preparedTargets = await peer.preparedTargets
        #expect(preparedTargets == [service, service])
        let progress = await updates.values
        #expect(progress.count == 1)
        guard case .profile(let graph) = progress.first else {
            Issue.record("Expected to keep the declared Profile graph")
            return
        }
        #expect(graph.primaryPackage == profile.primaryPackage)
        #expect(graph.connection == nil)
    }

    @Test func invalidatesTheGraphWhenServiceChangesDuringDependencyLookup() async throws {
        let realm = "demo@example.test"
        let serviceA = ActrId(realm: realm, serialNumber: 2)
        let serviceB = ActrId(realm: realm, serialNumber: 3)
        let currentService = OSAllocatedUnfairLock(initialState: serviceA)
        let updates = DiscoveryUpdates()
        let profile = profile(dependencies: [.init(alias: "worker", targetPackage: "worker")])

        do {
            _ = try await RealmServiceBinding.discoverySnapshot(in: profile, publish: { update, _ in
                await updates.record(update)
            }) {
                RealmServiceBinding.DiscoveryConnection(
                    front: ActrId(realm: realm, serialNumber: 1), service: serviceA,
                    kind: .attach,
                    prepareService: { _ in },
                    lookup: { _ in
                        currentService.withLock { $0 = serviceB }
                        return [ActrId(realm: realm, serialNumber: 42)]
                    },
                    validate: {
                        guard currentService.withLock({ $0 }) == serviceA else {
                            throw RealmDiscoveryConnectionChanged()
                        }
                    }
                )
            }
            Issue.record("Expected the stale graph to fail")
        } catch is RealmDiscoveryConnectionChanged {
            let progress = await updates.values
            #expect(progress.count == 2)
            #expect(progress.last == .connected(.init(frontId: "1.\(realm)", serviceId: "2.\(realm)", kind: .attach)))
        }
    }

    @Test func publishesTheDeclaredGraphBeforeAttemptingAnOfflineConnection() async throws {
        let updates = DiscoveryUpdates()
        let profile = profile(dependencies: [.init(alias: "worker", targetPackage: "worker")])

        do {
            _ = try await RealmServiceBinding.discoverySnapshot(in: profile, publish: { update, _ in
                await updates.record(update)
            }) {
                let published = await updates.values
                #expect(published.count == 1)
                throw RealmServiceError(message: "Primary Service offline")
            }
            Issue.record("Expected the offline connection to fail")
        } catch let error as RealmServiceError {
            #expect(error.message == "Primary Service offline")
        }

        let published = await updates.values
        guard case .profile(let graph) = published.first else {
            Issue.record("Expected a declared graph even though the primary Service is offline")
            return
        }
        #expect(graph.frontPackage == profile.frontPackage)
        #expect(graph.primaryPackage == profile.primaryPackage)
        #expect(graph.connection == nil)
        #expect(graph.packages.first { $0.reference == "service" }?.dependencies == [
            .init(alias: "worker", targetPackage: "worker"),
        ])
    }

    @Test func profileRefreshRebindsTheVerifierWithUnchangedProviderEndpoints() throws {
        let body = Data(#"{"provider":{"signaling":[{"url":"wss://example.test","priority":0}],"ice":[]}}"#.utf8)
        let verifier = RealmVerifierInfo(
            url: "https://example.test/verifier/v1", publicKey: String(repeating: "11", count: 32),
            policyDigest: String(repeating: "22", count: 32), allowUnboundStreams: true
        )
        func connection(sequence: UInt64, verifier: RealmVerifierInfo?) throws -> RealmServiceBinding.Connection {
            try RealmServiceBinding.Connection(
                profile: profile(dependencies: [], sequence: sequence, verifier: verifier), verifiedProfileBody: body
            )
        }
        let disabled = try connection(sequence: 1, verifier: nil)
        let stillDisabled = try connection(sequence: 2, verifier: nil)
        let enabled = try connection(sequence: 2, verifier: verifier)
        let refreshed = try connection(sequence: 3, verifier: verifier)
        #expect(disabled == stillDisabled)
        #expect(disabled != enabled)
        #expect(enabled != refreshed)
    }

    @Test func projectsSignedObservabilityIntoRuntimeConfigurationAndRejectsInsecureEndpoints() throws {
        let profileValue = profile(dependencies: [], sequence: 1, verifier: nil)
        let signedBody = Data(#"""
        {
          "provider":{"signaling":[{"url":"wss://example.test","priority":0}],"ice":[]},
          "observability":{"endpoint":"otlp+https://otel.example.test","logs_enabled":true}
        }
        """#.utf8)
        let binding = try RealmServiceBinding(
            profile: profileValue,
            verifiedProfileBody: signedBody,
            front: Data(),
            metadata: ActriumSessionMetadata(
                program: ProgramRelease(publisher: "example.test", name: "service", version: "1.0.0"),
                packageDigest: Data(),
                guestDigest: Data(),
                protocolFingerprint: Data(),
                runtime: ActriumRuntime(actriumVersion: "1.0.0", frontHostApi: "1.0", keelApi: "1.0"),
                programCapabilities: [],
                routes: []
            ),
            trustedFrontKey: Data(),
            capabilitiesJSON: #"{"hostModules":{}}"#,
            permissions: []
        )
        #expect(binding.connection.observability == .init(endpoint: "otlp+https://otel.example.test", logsEnabled: true))
        #expect(binding.configuration.contains("[observability]"))
        #expect(binding.configuration.contains("tracing_enabled = true"))
        #expect(binding.configuration.contains(#"tracing_endpoint = "otlp+https://otel.example.test""#))
        #expect(binding.configuration.contains(#"tracing_service_name = "actrium-client""#))
        #expect(binding.configuration.contains("logs_enabled = true"))
        #expect(binding.configuration.contains("enforce_public_destination = true"))

        for badEndpoint in [
            "http://otel.example.test:4318",
            "https://localhost:4317",
            "https://127.0.0.1:4317",
            "https://10.0.0.8:4317",
            "https://user:secret@otel.example.test",
        ] {
            let badBody = Data("""
            {"provider":{"signaling":[{"url":"wss://example.test","priority":0}],"ice":[]},"observability":{"endpoint":"\(badEndpoint)"}}
            """.utf8)
            #expect(throws: (any Error).self) {
                try RealmServiceBinding.Connection(profile: profileValue, verifiedProfileBody: badBody)
            }
        }
    }

    private func profile(
        dependencies: [RealmDependencyInfo], realm: String = "demo@example.test", sequence: UInt64 = 1,
        verifier: RealmVerifierInfo? = nil
    ) -> AppProfileInfo {
        let packages = [
            package("front", dependencies: [.init(alias: "service", targetPackage: "service")]),
            package("service", dependencies: dependencies),
            package("worker", dependencies: [.init(alias: "nested", targetPackage: "nested")]),
            package("cache"),
            package("blocked"),
            package("nested"),
        ]
        return AppProfileInfo(
            realmName: realm, applicationTemplateId: "demo", displayName: "Demo", status: "active", sequence: sequence,
            primaryPackage: "service", frontPackage: "front", packages: packages,
            packageHref: packages[0].href, packageSha256: "", packageType: packages[0].actrType,
            serviceHref: packages[1].href, serviceSha256: "", serviceType: packages[1].actrType,
            issuerUrl: "https://example.test/issuer", providerId: "example.test", verifier: verifier
        )
    }

    private func package(
        _ reference: String, dependencies: [RealmDependencyInfo] = [], displayName: String? = nil
    ) -> RealmPackageInfo {
        RealmPackageInfo(
            reference: reference, href: "https://example.test/\(reference).actr",
            sha256: "", actrType: "example.test/\(reference)@1.0.0", displayName: displayName,
            dependencies: dependencies, localPath: nil
        )
    }
}

private actor DiscoveryPeer {
    private var connected = true
    private(set) var preparedTargets: [ActrId] = []

    func disconnect() {
        connected = false
    }

    func prepare(_ target: ActrId) throws {
        preparedTargets.append(target)
        guard connected else { throw RealmServiceError(message: "Service disconnected") }
    }
}

private actor DiscoveryUpdates {
    private(set) var values: [RealmDiscoveryProgress] = []

    func record(_ update: RealmDiscoveryProgress) {
        values.append(update)
    }
}

private actor FrontLookup {
    let realm: String
    private(set) var requests: [String] = []

    init(realm: String) {
        self.realm = realm
    }

    func discover(_ type: ActrType) throws -> [ActrId] {
        requests.append(type.name)
        switch type.name {
        case "service":
            return [ActrId(realm: realm, serialNumber: 3)]
        case "worker":
            return [43, 42, 43].map { ActrId(realm: realm, serialNumber: $0) }
        case "nested":
            return [ActrId(realm: realm, serialNumber: 44)]
        case "cache":
            throw ActrError.NotFound(msg: "No route candidates")
        case "blocked":
            throw ActrError.PermissionDenied(msg: "Lookup denied")
        default:
            return []
        }
    }
}
