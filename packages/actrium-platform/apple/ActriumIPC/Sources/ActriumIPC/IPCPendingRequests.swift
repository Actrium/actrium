import Foundation

/// Request state shared with the IPC writer. A timeout distinguishes a write
/// that never started from one whose outcome can no longer be confirmed.
final class IPCRequestSendState: @unchecked Sendable {
    let deadline: DispatchTime
    private let lock = NSLock()
    private var started = false
    private var cancelled = false

    init(deadline: DispatchTime) { self.deadline = deadline }

    func canSend() -> Bool {
        lock.withLock { !cancelled && .now() < deadline }
    }

    func begin() -> Bool {
        lock.withLock {
            guard !cancelled, .now() < deadline else { return false }
            started = true
            return true
        }
    }

    var hasStarted: Bool { lock.withLock { started } }

    func cancel() {
        lock.withLock { cancelled = true }
    }
}

@MainActor
final class IPCPendingRequests<Reply> {
    private struct Entry {
        let tabId: String
        let state: IPCRequestSendState
        let reply: (Reply) -> Void
    }

    private let limit: Int
    private let perTabLimit: Int?
    private var entries: [UUID: Entry] = [:]

    init(limit: Int, perTabLimit: Int? = nil) {
        self.limit = limit
        self.perTabLimit = perTabLimit
    }

    func register(
        id: UUID, tabId: String, deadline: DispatchTime,
        timeout: @escaping (Bool) -> Reply, reply: @escaping (Reply) -> Void
    ) -> IPCRequestSendState? {
        guard entries.count < limit, entries[id] == nil else { return nil }
        if let perTabLimit, entries.values.lazy.filter({ $0.tabId == tabId }).count >= perTabLimit {
            return nil
        }
        let state = IPCRequestSendState(deadline: deadline)
        entries[id] = Entry(tabId: tabId, state: state, reply: reply)
        DispatchQueue.main.asyncAfter(deadline: deadline) { [weak self] in
            guard let self, self.entries[id]?.state === state else { return }
            self.complete(id: id, reply: timeout(state.hasStarted))
        }
        return state
    }

    func complete(id: UUID, tabId: String? = nil, reply: Reply) {
        guard let request = entries[id], tabId == nil || request.tabId == tabId else { return }
        entries.removeValue(forKey: id)
        request.state.cancel()
        request.reply(reply)
    }

    func close(tabId: String, reply: (UUID) -> Reply) {
        for (id, _) in entries.filter({ $0.value.tabId == tabId }) {
            complete(id: id, reply: reply(id))
        }
    }
}
