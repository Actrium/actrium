import Foundation

public struct RealmServiceStreamSend: Codable, Sendable {
    public static let requestEvent = "com.actrium.realmService.stream.send"
    public static let responseEvent = "com.actrium.realmService.stream.sent"
    public static let maxPayloadBytes = GuestFileImportCall.maxBytes
    public static let maxEncodedBytes = (maxPayloadBytes + 2) / 3 * 4

    public let id: UUID
    public let route: String
    public let streamId: String
    public let sequence: UInt64
    public let payloadBase64: String
    public let deadline: UInt64

    public init(route: String, streamId: String, sequence: UInt64, payloadBase64: String, timeoutMs: Int) {
        id = UUID()
        self.route = route
        self.streamId = streamId
        self.sequence = sequence
        self.payloadBase64 = payloadBase64
        deadline = (DispatchTime.now() + .milliseconds(max(0, min(timeoutMs, 300_000)))).uptimeNanoseconds
    }

    public var remainingMilliseconds: UInt64 {
        let now = DispatchTime.now().uptimeNanoseconds
        guard now < deadline else { return 0 }
        return min(300_000, (deadline - now) / 1_000_000)
    }
}

@MainActor
public final class RealmServiceStreamSender {
    private final class WriteState: @unchecked Sendable {
        private let lock = NSLock()
        private var cancelled = false
        private var started = false

        func begin(deadline: UInt64) -> Bool {
            lock.withLock {
                guard !cancelled, DispatchTime.now().uptimeNanoseconds < deadline else { return false }
                started = true
                return true
            }
        }

        func cancel() -> Bool {
            lock.withLock {
                cancelled = true
                return started
            }
        }
    }

    private struct Pending {
        let id: UUID
        let state: WriteState
        let reply: (RealmServiceReply) -> Void
    }

    private let connection: IPCHelperConnection
    private var pending: [String: Pending] = [:]

    public init(connection: IPCHelperConnection) {
        self.connection = connection
    }

    public func send(_ call: RealmServiceStreamSend, tabId: String, reply: @escaping (RealmServiceReply) -> Void) {
        let id = call.id
        let deadline = call.deadline
        guard call.remainingMilliseconds > 0 else {
            reply(Self.failure(id, "realm_service_timeout", "The stream send expired before writing."))
            return
        }
        guard pending[tabId] == nil else {
            reply(Self.failure(id, "realm_service_busy", "Another stream send is pending for this tab."))
            return
        }
        let state = WriteState()
        pending[tabId] = Pending(id: id, state: state, reply: reply)
        DispatchQueue.main.asyncAfter(deadline: DispatchTime(uptimeNanoseconds: deadline)) { [weak self] in
            self?.expire(id: id, tabId: tabId)
        }
        enqueue(call, tabId: tabId, state: state)
    }

    private func enqueue(_ call: RealmServiceStreamSend, tabId: String, state: WriteState) {
        let id = call.id
        let deadline = call.deadline
        let retainedBytes = call.payloadBase64.utf8.count + call.route.utf8.count + call.streamId.utf8.count + 256
        do {
            try connection.enqueueHostEvent(
                name: RealmServiceStreamSend.requestEvent, tabId: tabId, retainedBytes: retainedBytes,
                prepareJSON: {
                    guard call.remainingMilliseconds > 0 else { return nil }
                    let encoder = JSONEncoder()
                    encoder.outputFormatting = .withoutEscapingSlashes
                    return try String(decoding: encoder.encode(call), as: UTF8.self)
                },
                beginSend: { state.begin(deadline: deadline) },
                deadline: DispatchTime(uptimeNanoseconds: deadline)
            ) { [weak self] error in
                guard let error else { return }
                DispatchQueue.main.async { [weak self] in self?.writeFailed(id: id, tabId: tabId, error: error) }
            }
        } catch {
            writeFailed(id: id, tabId: tabId, error: error)
        }
    }

    public func receive(json: String, tabId: String) {
        guard let reply = try? JSONDecoder().decode(RealmServiceReply.self, from: Data(json.utf8)),
              pending[tabId]?.id == reply.id else { return }
        pending.removeValue(forKey: tabId)?.reply(reply)
    }

    public func close(tabId: String) {
        guard let entry = pending.removeValue(forKey: tabId) else { return }
        let started = entry.state.cancel()
        entry.reply(Self.failure(entry.id, started ? "delivery_uncertain" : "realm_tab_closed", "The tab closed during the stream send."))
    }

    private func expire(id: UUID, tabId: String) {
        guard pending[tabId]?.id == id, let entry = pending.removeValue(forKey: tabId) else { return }
        if entry.state.cancel() {
            entry.reply(Self.failure(id, "delivery_uncertain", "The stream send timed out after writing began."))
        } else {
            entry.reply(Self.failure(id, "realm_service_timeout", "The stream send expired before writing."))
        }
    }

    private func writeFailed(id: UUID, tabId: String, error: Error) {
        guard pending[tabId]?.id == id, let entry = pending.removeValue(forKey: tabId) else { return }
        _ = entry.state.cancel()
        switch error {
        case IPCError.sendQueueFull:
            entry.reply(Self.failure(id, "realm_service_busy", "The stream send queue is full."))
        case IPCError.writeTimedOut:
            entry.reply(Self.failure(id, "realm_service_timeout", error.localizedDescription))
        case IPCError.writeDeliveryUncertain:
            entry.reply(Self.failure(id, "delivery_uncertain", error.localizedDescription))
        default:
            entry.reply(RealmServiceReply(id: id, failure: RealmServiceFailure(error: error)))
        }
    }

    private static func failure(_ id: UUID, _ code: String, _ message: String) -> RealmServiceReply {
        RealmServiceReply(id: id, failure: RealmServiceFailure(code: code, message: message))
    }
}
