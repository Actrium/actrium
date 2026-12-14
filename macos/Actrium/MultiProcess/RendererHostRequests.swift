import Foundation

@MainActor
final class RendererHostRequests {
    private var active: [UUID: Set<UUID>] = [:]

    func isBusy(_ tabId: UUID) -> Bool { active[tabId] != nil }

    func begin(for tabId: UUID) -> @MainActor () -> Void {
        let id = UUID()
        active[tabId, default: []].insert(id)
        return {
            self.active[tabId]?.remove(id)
            if self.active[tabId]?.isEmpty == true {
                self.active.removeValue(forKey: tabId)
            }
        }
    }

    /// Reserve synchronously so a capacity check cannot race the queued task.
    @discardableResult
    func enqueue(for tabId: UUID, _ operation: @escaping @MainActor () async -> Void) -> Task<Void, Never> {
        let finish = begin(for: tabId)
        return Task {
            defer { finish() }
            await operation()
        }
    }
}
