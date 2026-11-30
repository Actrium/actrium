import ActrBindings
import ActriumCore
import ActriumIPC
import Foundation
import Testing
@testable import Actrium

struct RealmDiscoveryTests {
    @MainActor
    @Test func listsRealmTabsAcrossWindowsAndRejectsClosedSources() async throws {
        let firstWindow = BrowserViewModel()
        let secondWindow = BrowserViewModel()
        let discovery = Tab(title: "ACTR Discovery", systemTabType: .actrDiscovery)
        let firstSource = Tab(title: "First Front")
        let secondSource = Tab(title: "Second Front")
        let closedSource = Tab(title: "Closed Front")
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

        secondWindow.tabs = []
        let second = try #require(sources.first(where: { $0.tabId == secondSource.id }))
        let selection = try await send(
            .discover(sourceTabId: second.tabId, sourceBindingId: second.bindingId), from: discovery.id, to: bindings
        )
        guard case .failure(let failure) = selection else { Issue.record("Expected a closed source failure"); return }
        #expect(failure.message == "The source Realm tab is no longer available.")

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
        )
        guard case .failure(let failure) = response else {
            Issue.record("Expected a stale selection failure")
            return
        }
        #expect(failure.message == "The selected Realm Front changed. Return to Realm Tabs and select it again.")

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
    private func send(
        _ operation: RealmDiscoveryRequest.Operation, from tabId: UUID, to bindings: RealmServiceBindings
    ) async throws -> RealmDiscoveryReply.Payload {
        let request = RealmDiscoveryRequest(id: UUID(), operation: operation)
        let data = try JSONEncoder().encode(request)
        let response = try await bindings.discoveryReply(to: String(decoding: data, as: UTF8.self), from: tabId)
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

    @Test func resolvesOnlyThePrimaryServiceDependenciesUsingTheFrontLookup() async throws {
        let realm = "demo@example.test"
        let lookup = FrontLookup(realm: realm)
        let profile = profile(dependencies: [
            .init(alias: "worker", targetPackage: "worker"),
            .init(alias: "cache", targetPackage: "cache"),
            .init(alias: "blocked", targetPackage: "blocked"),
            .init(alias: "warm-worker", targetPackage: "worker"),
        ])

        let results = try await RealmServiceBinding.discoverDependencies(in: profile) { type in
            try await lookup.discover(type)
        }

        #expect(results.map(\.alias) == ["blocked", "cache", "warm-worker", "worker"])
        #expect(results.map(\.actorType) == [
            "example.test/blocked@1.0.0", "example.test/cache@1.0.0",
            "example.test/worker@1.0.0", "example.test/worker@1.0.0",
        ])
        #expect(results.map(\.actorId) == [nil, nil, "2a.\(realm)", "2a.\(realm)"])
        #expect(results[0].errorMessage != nil)
        #expect(results[1...].allSatisfy { $0.errorMessage == nil })
        let requests = await lookup.requests
        #expect(requests.sorted() == ["blocked", "cache", "worker"])

        let snapshot = RealmDiscoverySnapshot(
            realm: realm, frontType: profile.packageType, frontId: "1.\(realm)",
            serviceType: profile.serviceType, serviceId: "2.\(realm)", dependencies: results
        )
        let encoded = try JSONEncoder().encode(snapshot)
        #expect(try JSONDecoder().decode(RealmDiscoverySnapshot.self, from: encoded) == snapshot)
    }

    @Test func displaysTheConnectedServiceWhenDiscoveryWouldReturnADifferentService() async throws {
        let realm = "demo@example.test"
        let lookup = FrontLookup(realm: realm)
        let profile = profile(dependencies: [.init(alias: "worker", targetPackage: "worker")])
        let snapshot = try await RealmServiceBinding.discoverySnapshot(
            in: profile,
            front: ActrId(realm: realm, serialNumber: 1),
            connectedService: ActrId(realm: realm, serialNumber: 2)
        ) { type in
            try await lookup.discover(type)
        }

        #expect(snapshot.serviceId == "2.\(realm)")
        #expect(snapshot.dependencies.map(\.actorId) == ["2a.\(realm)"])
        let requests = await lookup.requests
        #expect(requests == ["worker"])
    }

    @Test func doesNotQueryWhenThePrimaryServiceHasNoMappings() async throws {
        let lookup = FrontLookup(realm: "demo@example.test")
        let results = try await RealmServiceBinding.discoverDependencies(in: profile(dependencies: [])) { type in
            try await lookup.discover(type)
        }

        #expect(results.isEmpty)
        let requests = await lookup.requests
        #expect(requests.isEmpty)
    }

    private func profile(dependencies: [RealmDependencyInfo], realm: String = "demo@example.test") -> RealmProfileInfo {
        let packages = [
            package("front", dependencies: [.init(alias: "service", targetPackage: "service")]),
            package("service", dependencies: dependencies),
            package("worker", dependencies: [.init(alias: "nested", targetPackage: "nested")]),
            package("cache"),
            package("blocked"),
            package("nested"),
        ]
        return RealmProfileInfo(
            realmName: realm, displayName: "Demo", status: "active", sequence: 1,
            primaryPackage: "service", frontPackage: "front", packages: packages,
            packageHref: packages[0].href, packageSha256: "", packageType: packages[0].actorType,
            serviceHref: packages[1].href, serviceSha256: "", serviceType: packages[1].actorType,
            issuerUrl: "https://example.test/issuer", providerId: "example.test"
        )
    }

    private func package(_ reference: String, dependencies: [RealmDependencyInfo] = []) -> RealmPackageInfo {
        RealmPackageInfo(
            reference: reference, href: "https://example.test/\(reference).actr",
            sha256: "", actorType: "example.test/\(reference)@1.0.0", dependencies: dependencies, localPath: nil
        )
    }
}

private actor FrontLookup {
    let realm: String
    private(set) var requests: [String] = []

    init(realm: String) {
        self.realm = realm
    }

    func discover(_ type: ActrType) throws -> ActrId? {
        requests.append(type.name)
        switch type.name {
        case "service":
            return ActrId(realm: realm, serialNumber: 3)
        case "worker":
            return ActrId(realm: realm, serialNumber: 42)
        case "cache":
            throw ActrError.NotFound(msg: "No route candidates")
        default:
            throw ActrError.DependencyNotFound(serviceName: type.name, detail: "Not in the Front lock")
        }
    }
}
