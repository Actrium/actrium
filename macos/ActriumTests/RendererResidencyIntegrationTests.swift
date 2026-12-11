import ActriumCore
import ActriumIPC
import AppKit
import Testing
@testable import Actrium

@MainActor
struct RendererResidencyIntegrationTests {
    @Test func tenOrdinarySurfacesStayResidentAndAnUnloadedTabCanReturn() async throws {
        let storage = GuestStorageDatabase(database: GuestLocalStorage(path: ":memory:"))
        let pool = RendererProcessPool(localStorage: RendererLocalStorage(access: storage),
                                       residencyPolicy: .init(physicalMemory: 8 << 30))
        defer { pool.shutdown() }
        let tabs = (0..<11).map { _ in UUID() }
        var background: [UUID: Date] = [:]
        pool.reloadableBackgroundTabLastUse = { background[$0] }
        _ = try pool.allocateRenderer(for: UUID(), fingerprint: "system.history")

        var workers: [String] = []
        for index in 0..<10 {
            workers.append(try await open(index, tab: tabs[index], pool: pool))
        }
        #expect(Set(workers).count == 10)
        for index in 0..<10 {
            #expect(pool.rendererIdentifier(for: tabs[index]) == workers[index])
        }

        let sibling = UUID()
        let shared = try await open(2, tab: sibling, pool: pool)
        #expect(shared == workers[2])
        background[tabs[2]] = Date(timeIntervalSince1970: 1)
        // The other tab in the same worker is still visible.
        #expect(throws: RendererProcessPoolError.self) {
            try pool.allocateRenderer(for: tabs[10], fingerprint: "probe-10")
        }
        background[sibling] = Date(timeIntervalSince1970: 2)
        try verifyRendererActivityProtectsSharedRenderer(tab: sibling, pool: pool)
        try await verifySubscriptionProtectsSharedRenderer(tab: sibling, nextTab: tabs[10], pool: pool)
        background[tabs[3]] = Date(timeIntervalSince1970: 3)
        _ = try await open(10, tab: tabs[10], pool: pool)
        #expect(pool.isTabUnloaded(tabs[2]))
        #expect(pool.isTabUnloaded(sibling))
        #expect(pool.rendererIdentifier(for: tabs[3]) == workers[3])

        try await verifyRestoreAfterRapidSwitch(pool: pool, tabs: tabs, workers: workers, sibling: sibling,
                                              setVictimActive: { active in
                                                  background[tabs[3]] = active ? nil : Date(timeIntervalSince1970: 3)
                                              })
    }

    private func verifyRestoreAfterRapidSwitch(
        pool: RendererProcessPool, tabs: [UUID], workers: [String], sibling: UUID, setVictimActive: (Bool) -> Void
    ) async throws {
        let window = BrowserViewModel(saveBrowserSession: { _, _ in })
        window.tabs = [Tab(title: "A", id: tabs[2]), Tab(title: "B", id: sibling)]
        pool.isTabFocused = { window.actriumMode == .focus(tabId: $0) }
        window.switchToTab(id: tabs[2])
        let queuedRestore = Task { @MainActor in
            try pool.allocateRenderer(for: tabs[2], fingerprint: "probe-2")
        }
        window.switchToTab(id: sibling)
        do {
            _ = try await queuedRestore.value
            Issue.record("A stale restore evicted another Renderer")
        } catch RendererProcessPoolError.tabUnloaded {}
        #expect(pool.isTabUnloaded(tabs[2]))
        #expect(pool.rendererIdentifier(for: tabs[3]) == workers[3])

        setVictimActive(true)
        let surface = RendererSurfaceHostView(frame: .zero, rendererPool: pool)
        let coordinator = ViewBridgeCoordinator()
        defer { surface.prepareForReuse() }
        surface.coordinator = coordinator
        surface.tabId = sibling
        surface.fingerprint = "probe-2"
        surface.isFocusedTab = true
        let config: [String: Any] = ["title": "B", "reloadKey": 0, "containerWidth": 320, "containerHeight": 240]
        surface.apply(config: config)
        try await waitForSurface { surface.accessibilityChildren()?.first is NSTextField }
        #expect(pool.isTabUnloaded(sibling))
        setVictimActive(false)
        surface.apply(config: config)
        #expect(surface.accessibilityChildren()?.first is NSTextField)

        window.switchToTab(id: tabs[2])
        surface.isFocusedTab = false
        window.switchToTab(id: sibling)
        surface.isFocusedTab = true
        surface.apply(config: config)
        try await waitForSurface { coordinator.xpcServiceReady && coordinator.hasConnection }
        let restored = try #require(pool.worker(for: sibling))
        #expect(restored.id != workers[2])
        #expect((restored.surfaces[sibling] ?? 0) != 0)
        #expect(!pool.isTabUnloaded(sibling))
        #expect(pool.isTabUnloaded(tabs[2]))
        #expect(pool.isTabUnloaded(tabs[3]))
    }

    private func waitForSurface(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition(), .now < deadline { try await Task.sleep(for: .milliseconds(10)) }
        try #require(condition())
    }

    private func verifyRendererActivityProtectsSharedRenderer(tab: UUID, pool: RendererProcessPool) throws {
        let worker = try #require(pool.worker(for: tab))
        let first = RendererActivityCall(id: UUID(), reloadKey: 0)
        let second = RendererActivityCall(id: UUID(), reloadKey: 0)
        let stale = RendererActivityCall(id: second.id, reloadKey: 99)
        func send(_ name: String, _ call: RendererActivityCall) throws {
            let handled = pool.handleNativeActivity(name, json: try call.encoded(), tab: tab.uuidString, worker: worker)
            #expect(handled)
        }
        try send(RendererActivityCall.begin, stale)
        #expect(pool.canAllocate(fingerprint: "probe-10"))
        try send(RendererActivityCall.begin, first)
        try send(RendererActivityCall.begin, second)
        try send(RendererActivityCall.end, first)
        try send(RendererActivityCall.end, stale)
        #expect(!pool.canAllocate(fingerprint: "probe-10"))
        try send(RendererActivityCall.end, second)
        #expect(pool.canAllocate(fingerprint: "probe-10"))
    }

    private func verifySubscriptionProtectsSharedRenderer(tab: UUID, nextTab: UUID, pool: RendererProcessPool) async throws {
        let bindings = RealmServiceBindings.shared
        let binding = ControlledRealmServiceBinding()
        await binding.setCompletesSubscribeImmediately()
        bindings.attach(binding, to: tab)
        defer { bindings.remove(tab) }
        let subscription = RealmServiceEventSubscription(id: UUID(), events: ["notes.changed"])
        try await bindings.subscribe(subscription, tabId: tab)
        #expect(throws: RendererProcessPoolError.self) {
            try pool.allocateRenderer(for: nextTab, fingerprint: "probe-10")
        }
        bindings.unsubscribe(subscription.id, tabId: tab)
        #expect(pool.canAllocate(fingerprint: "probe-10"))
    }

    private func open(_ index: Int, tab id: UUID, pool: RendererProcessPool) async throws -> String {
        let renderer = try pool.allocateRenderer(for: id, fingerprint: "probe-\(index)")
        var config: [String: Any] = [
            "title": "Probe \(index)", "containerWidth": 320, "containerHeight": 240,
            "permissions": [String](), "reloadKey": 0,
            "unifiedScript": """
            // keel:v1-linkage {"guestEntry":"workload/guest.js","links":[["keel/guest","Text"]]}
            globalThis.probeNumber = \(index);
            """,
            "capabilityManifestJSON": """
            {"schemaVersion":1,"keelApi":"1.0","guestEntry":"workload/guest.js","imports":["keel/guest"],
             "hostModules":{},"components":["Text"]}
            """,
        ]
        if index == 2 {
            config["permissions"] = [GuestFileImportCall.capability]
            config["unifiedScript"] = """
            // keel:v1-linkage {"guestEntry":"workload/guest.js","links":[["host:file-import","pick"]]}
            globalThis.probeNumber = 2;
            """
            config["capabilityManifestJSON"] = """
            {"schemaVersion":1,"keelApi":"1.0","guestEntry":"workload/guest.js","imports":["host:file-import"],
             "hostModules":{"file-import":{"rpc":["pick"]}},"components":[]}
            """
        } else if index == 3 {
            config["legacyActrBridge"] = true
            config["unifiedScript"] = "globalThis.probeNumber = 3;"
            config.removeValue(forKey: "capabilityManifestJSON")
        }
        let context = try await pool.prepareTab(tabId: id, config: config)
        try #require(context != 0)
        return renderer
    }
}
