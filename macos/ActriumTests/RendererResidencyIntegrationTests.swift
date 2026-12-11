import ActriumCore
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
        background[tabs[3]] = Date(timeIntervalSince1970: 3)
        _ = try await open(10, tab: tabs[10], pool: pool)
        #expect(pool.isTabUnloaded(tabs[2]))
        #expect(pool.isTabUnloaded(sibling))
        #expect(pool.rendererIdentifier(for: tabs[3]) == workers[3])

        background.removeValue(forKey: tabs[2])
        pool.resumeUnloadedTab(tabs[2])
        let restored = try await open(2, tab: tabs[2], pool: pool)
        #expect(restored != workers[2])
        #expect(pool.isTabUnloaded(sibling))
        #expect(pool.isTabUnloaded(tabs[3]))
    }

    private func open(_ index: Int, tab id: UUID, pool: RendererProcessPool) async throws -> String {
        let renderer = try pool.allocateRenderer(for: id, fingerprint: "probe-\(index)")
        let context = try await pool.prepareTab(tabId: id, config: [
            "title": "Probe \(index)", "containerWidth": 320, "containerHeight": 240,
            "permissions": [String](), "reloadKey": 0,
            "unifiedScript": """
            // keel:v1-linkage {"guestEntry":"workload/guest.js","reloadSafe":true,"links":[["keel/guest","Text"]]}
            globalThis.probeNumber = \(index);
            """,
            "capabilityManifestJSON": """
            {"schemaVersion":1,"keelApi":"1.0","guestEntry":"workload/guest.js","imports":["keel/guest"],
             "hostModules":{},"components":["Text"]}
            """,
        ])
        try #require(context != 0)
        return renderer
    }
}
