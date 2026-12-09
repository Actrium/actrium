import Foundation

/// Identifies one Guest session in one window. Restored tabs can share a UUID
/// across windows, so registries that outlive a single window must key by both.
struct GuestSessionKey: Hashable {
    let tabId: UUID
    let windowId: UUID?
}

struct CapabilitySessionGrantSnapshot: Equatable {
    let grants: [String: String]
    let revision: Int
}

/// In-memory, per-Guest capability decisions for the current application run.
///
/// Decisions are keyed by the window that owns the Guest session: two windows
/// can restore the same tab UUID, and a grant made in one must not authorize
/// the other.
final class CapabilitySessionGrantStore {
    static let shared = CapabilitySessionGrantStore()

    private var decisions: [GuestSessionKey: [String: String]] = [:]
    private(set) var revision = 1

    @discardableResult
    func recordDecision(
        tabId: UUID, windowId: UUID? = nil, capability: String, granted: Bool
    ) -> CapabilitySessionGrantSnapshot {
        revision += 1
        let key = GuestSessionKey(tabId: tabId, windowId: windowId)
        decisions[key, default: [:]][capability] = granted ? "granted" : "denied"
        return snapshot(for: tabId, windowId: windowId)
    }

    func snapshot(for tabId: UUID, windowId: UUID? = nil) -> CapabilitySessionGrantSnapshot {
        let key = GuestSessionKey(tabId: tabId, windowId: windowId)
        return CapabilitySessionGrantSnapshot(grants: decisions[key] ?? [:], revision: revision)
    }

    func clear(tabId: UUID, windowId: UUID? = nil) {
        let key = GuestSessionKey(tabId: tabId, windowId: windowId)
        guard decisions.removeValue(forKey: key) != nil else { return }
        revision += 1
    }

    /// Drops every decision owned by one window when that window closes.
    /// Windowless decisions are not owned by any window.
    func clearWindow(_ windowId: UUID) {
        let keys = decisions.keys.filter { $0.windowId == windowId }
        guard !keys.isEmpty else { return }
        for key in keys {
            decisions.removeValue(forKey: key)
        }
        revision += 1
    }
}
