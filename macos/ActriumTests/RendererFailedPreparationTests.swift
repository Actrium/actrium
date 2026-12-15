import ActriumCore
import Foundation
import Testing
@testable import Actrium

@MainActor
struct RendererFailedPreparationTests {
    @Test(arguments: [false, true])
    func finishedPreparationCanYieldItsSlotAfterFailureOrCancellation(cancel: Bool) async throws {
        let storage = GuestStorageDatabase(database: GuestLocalStorage(path: ":memory:"))
        let pool = RendererProcessPool(localStorage: RendererLocalStorage(access: storage))
        defer { pool.shutdown() }
        pool.memoryPressureSource?.cancel()
        pool.pressure = .warning
        let tab = UUID()
        _ = try pool.allocateRenderer(for: tab, fingerprint: "failed-front")
        pool.pressure = .critical
        pool.reloadableBackgroundTabLastUse = { $0 == tab ? .distantPast : nil }
        #expect(!pool.canAllocate(fingerprint: "next-front"))

        if cancel {
            let pending = Task { try await pool.prepareTab(tabId: tab, config: [:]) }
            pending.cancel()
            await #expect(throws: CancellationError.self) { try await pending.value }
        } else {
            await #expect(throws: RendererProcessPoolError.self) {
                try await pool.prepareTab(tabId: tab, config: ["invalid": Date()])
            }
        }

        pool.reloadableBackgroundTabLastUse = { _ in nil }
        #expect(!pool.canAllocate(fingerprint: "next-front"))
        pool.reloadableBackgroundTabLastUse = { $0 == tab ? .distantPast : nil }
        let worker = try #require(pool.worker(for: tab))
        let finish = worker.hostRequests.begin(for: tab)
        #expect(!pool.canAllocate(fingerprint: "next-front"))
        finish()

        let next = UUID()
        _ = try pool.allocateRenderer(for: next, fingerprint: "next-front")
        #expect(pool.isTabUnloaded(tab))
        #expect(pool.rendererIdentifier(for: next) != nil)
    }
}
