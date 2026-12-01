import Foundation

/// One marker per live tab. A discarded snapshot does not retain its payload.
public final class AccessibilitySnapshotDelivery: @unchecked Sendable {
    private let lock = NSLock()
    private var needsRefresh = false

    public init() {}

    public func takeRefreshRequest() -> Bool {
        lock.withLock {
            defer { needsRefresh = false }
            return needsRefresh
        }
    }

    fileprivate func setNeedsRefresh(_ needed: Bool) {
        lock.withLock { needsRefresh = needed }
    }
}

enum IPCHostUpdate: Equatable, Sendable {
    case mouseMove(String)
    case viewport(String)
}

enum IPCWritePolicy: Sendable {
    case required
    /// Droppable diagnostics (e.g. console forwarding): a full queue drops
    /// the message instead of retiring the connection. Losing a log line is
    /// always preferable to losing the renderer.
    case diagnostic
    case controlRequest
    case stream
    case terminal
    case hostUpdate(IPCHostUpdate)
    case request
    case accessibilitySnapshot(String, AccessibilitySnapshotDelivery?)

    var isRequired: Bool {
        if case .required = self { return true }
        return false
    }

    var isDiagnostic: Bool {
        if case .diagnostic = self { return true }
        return false
    }

    var isTerminal: Bool {
        if case .terminal = self { return true }
        return false
    }

    var isHostStream: Bool {
        switch self {
        case .stream, .terminal: return true
        default: return false
        }
    }

    var hostUpdate: IPCHostUpdate? {
        if case .hostUpdate(let update) = self { return update }
        return nil
    }

    var snapshotTabId: String? {
        if case .accessibilitySnapshot(let tabId, _) = self { return tabId }
        return nil
    }
}

/// Serializes writes for one IPC connection without retaining unbounded Dispatch work.
/// The lock protects queue state only. The drain never holds it during I/O.
final class IPCWriteBacklog: @unchecked Sendable {
    private struct Write {
        let bytes: Int
        let policy: IPCWritePolicy
        let isCancelled: (@Sendable () -> Bool)?
        let perform: @Sendable () -> Error?
        let completion: @Sendable (Error?) -> Void
    }

    private enum Refresh {
        case none, pending, scheduled
    }

    // Allow two full frames and reserve another for required messages.
    static let terminalByteLimit = 64 * 1024
    private static let hostUpdateByteLimit = 128 * 1024
    private static let frameBytes = IPCFrameLimits.maxFrameBytes + MemoryLayout<UInt32>.size
    private let lock = NSLock()
    private var pending: [Write] = []
    private var occupiedBytes = 0
    private var occupiedFrames = 0
    private var terminalBytes = 0
    private var terminalFrames = 0
    private var updateBytes = 0
    private var updateFrames = 0
    private var draining = false
    private var refresh = Refresh.none

    func enqueue(
        bytes: Int, policy: IPCWritePolicy, on queue: DispatchQueue,
        isCancelled: (@Sendable () -> Bool)? = nil,
        perform: @escaping @Sendable () -> Error?, completion: @escaping @Sendable (Error?) -> Void,
        onAccessibilityRefresh: @escaping @Sendable () -> Void
    ) throws {
        let write = Write(bytes: bytes, policy: policy, isCancelled: isCancelled, perform: perform, completion: completion)
        let startDrain = try lock.withLock {
            if !hasRoom(for: write) { discardCancelledWrites() }
            guard try admit(write) else { return false }
            reserve(write)
            if !policy.isHostStream, let streamStart = pending.firstIndex(where: { $0.policy.isHostStream }) {
                // Control messages keep their order and can pass stream frames
                // that have not started writing.
                pending.insert(write, at: streamStart)
            } else {
                pending.append(write)
            }
            guard !draining else { return false }
            draining = true
            return true
        }
        if startDrain { queue.async { self.drain(onAccessibilityRefresh: onAccessibilityRefresh) } }
    }

    private func admit(_ write: Write) throws -> Bool {
        switch write.policy {
        case .accessibilitySnapshot(let tabId, let delivery):
            if let previous = pending.firstIndex(where: { $0.policy.snapshotTabId == tabId }) {
                release(pending.remove(at: previous))
            }
            guard hasRoom(for: write) else {
                markDroppedSnapshot(write)
                return false
            }
            delivery?.setNeedsRefresh(false)
            return true
        case .required, .controlRequest:
            // Diagnostics are droppable by contract: reclaim their capacity
            // first. Only sacrifice accessibility snapshots — which must be
            // rebuilt and republished after the queue drains — when dropping
            // every queued log line still leaves no room.
            while !hasRoom(for: write), let diagnostic = pending.firstIndex(where: { $0.policy.isDiagnostic }) {
                release(pending.remove(at: diagnostic))
            }
            while !hasRoom(for: write), let snapshot = pending.firstIndex(where: { $0.policy.snapshotTabId != nil }) {
                let dropped = pending.remove(at: snapshot)
                release(dropped)
                markDroppedSnapshot(dropped)
            }
            guard hasRoom(for: write) else { throw IPCError.sendQueueFull }
            return true
        case .hostUpdate(let update):
            coalesce(update, replacingWith: write)
        case .request, .stream, .terminal, .diagnostic:
            break
        }
        guard hasRoom(for: write) else { throw IPCError.sendQueueFull }
        return true
    }

    private func discardCancelledWrites() {
        for index in pending.indices.reversed() where pending[index].isCancelled?() == true {
            release(pending.remove(at: index))
        }
    }

    private func coalesce(_ update: IPCHostUpdate, replacingWith write: Write) {
        // A click, key, or other control frame is a barrier. Future motion
        // and viewport updates cannot replace state used by that frame.
        let start = pending.lastIndex {
            !$0.policy.isHostStream && $0.policy.hostUpdate == nil
        }.map { $0 + 1 } ?? pending.startIndex
        guard let previous = pending[start...].firstIndex(where: { $0.policy.hostUpdate == update }),
              write.bytes <= Self.hostUpdateByteLimit - updateBytes + pending[previous].bytes else { return }
        release(pending.remove(at: previous))
    }

    private func hasRoom(for write: Write) -> Bool {
        let byteLimit: Int
        let frameLimit: Int
        switch write.policy {
        case .terminal:
            return write.bytes <= Self.terminalByteLimit - terminalBytes && terminalFrames < 32
        case .hostUpdate:
            return write.bytes <= Self.hostUpdateByteLimit - updateBytes && updateFrames < 64
        case .required, .controlRequest:
            byteLimit = Self.frameBytes * 3
            frameLimit = IPCFrameLimits.maxQueuedRendererFrames
        case .request, .stream, .accessibilitySnapshot, .diagnostic:
            byteLimit = Self.frameBytes * 2
            frameLimit = IPCFrameLimits.maxQueuedNonRequiredFrames
        }
        return write.bytes <= byteLimit - occupiedBytes && occupiedFrames < frameLimit
    }

    private func drain(onAccessibilityRefresh: () -> Void) {
        while let write = next() {
            let error = write.perform()
            let shouldRefresh = lock.withLock {
                release(write)
                guard refresh == .pending, canRefreshSnapshot else { return false }
                refresh = .scheduled
                return true
            }
            write.completion(error)
            if shouldRefresh { onAccessibilityRefresh() }
        }
    }

    private var canRefreshSnapshot: Bool {
        // Leave room for any permitted snapshot before asking the renderer to rebuild it.
        occupiedBytes <= Self.frameBytes && occupiedFrames < IPCFrameLimits.maxQueuedNonRequiredFrames
    }

    private func markDroppedSnapshot(_ write: Write) {
        guard case .accessibilitySnapshot(_, let delivery?) = write.policy else { return }
        delivery.setNeedsRefresh(true)
        if refresh == .none { refresh = .pending }
    }

    func takeAccessibilityRefresh() -> Bool {
        lock.withLock {
            guard refresh == .scheduled else { return false }
            // A refill before the main actor runs defers the refresh until room returns.
            guard canRefreshSnapshot else {
                refresh = .pending
                return false
            }
            refresh = .none
            return true
        }
    }

    private func next() -> Write? {
        lock.withLock {
            if !pending.isEmpty { return pending.removeFirst() }
            draining = false
            return nil
        }
    }

    private func reserve(_ write: Write) { adjustOccupancy(for: write, direction: 1) }

    private func release(_ write: Write) { adjustOccupancy(for: write, direction: -1) }

    private func adjustOccupancy(for write: Write, direction: Int) {
        let bytes = direction * write.bytes
        switch write.policy {
        case .terminal:
            terminalBytes += bytes
            terminalFrames += direction
        case .hostUpdate:
            updateBytes += bytes
            updateFrames += direction
        default:
            occupiedBytes += bytes
            occupiedFrames += direction
        }
    }
}
