import Foundation

@MainActor
public final class RealmServiceClient {
    private let connection: IPCHelperConnection
    private let pending = IPCPendingRequests<RealmServiceReply>(limit: 128, perTabLimit: 32)

    public init(connection: IPCHelperConnection) {
        self.connection = connection
    }

    public func send(_ call: RealmServiceCall, tabId: String, reply: @escaping (RealmServiceReply) -> Void) {
        let id = call.id
        guard (1...300_000).contains(call.timeoutMs) else {
            reply(Self.failure(id, code: "invalid_service_call", "Invalid Service call timeout."))
            return
        }
        let deadline = DispatchTime.now() + .milliseconds(call.timeoutMs)
        guard let state = pending.register(
            id: id, tabId: tabId, deadline: deadline, timeout: { started in
                if started && call.streamChunk != nil {
                    return Self.failure(id, code: "delivery_uncertain", "The Service DataStream send timed out after writing began. Delivery is uncertain.")
                }
                return Self.failure(id, code: "realm_service_timeout", "The Service call timed out.")
            }, reply: reply
        ) else {
            reply(Self.failure(id, code: "realm_service_busy", "Too many pending Service calls."))
            return
        }
        do {
            try connection.enqueueHostEvent(
                name: RealmServiceCall.requestEvent, tabId: tabId, retainedBytes: Self.retainedBytes(call)
            ) {
                guard state.canSend() else { return nil }
                let encoder = JSONEncoder()
                encoder.outputFormatting = .withoutEscapingSlashes
                return try String(decoding: encoder.encode(call.withStreamDeadline(deadline)), as: UTF8.self)
            } beginSend: {
                // Check again after encoding so an expired request cannot start writing.
                state.begin()
            } completion: { [weak self] error in
                guard let error else { return }
                DispatchQueue.main.async { [weak self] in self?.sendFailed(id: id, error: error) }
            }
        } catch {
            sendFailed(id: id, error: error)
        }
    }

    public func receive(json: String, tabId: String) {
        guard let reply = try? JSONDecoder().decode(RealmServiceReply.self, from: Data(json.utf8)) else { return }
        pending.complete(id: reply.id, tabId: tabId, reply: reply)
    }

    public func close(tabId: String) {
        pending.close(tabId: tabId) {
            Self.failure($0, code: "realm_tab_closed", "The tab was closed.")
        }
    }

    private func sendFailed(id: UUID, error: Error) {
        if case IPCError.sendQueueFull = error {
            complete(Self.failure(id, code: "realm_service_busy", "Too many pending Service calls."))
        } else {
            complete(RealmServiceReply(id: id, failure: RealmServiceFailure(error: error)))
        }
    }

    private func complete(_ reply: RealmServiceReply) {
        pending.complete(id: reply.id, reply: reply)
    }

    private static func retainedBytes(_ call: RealmServiceCall) -> Int {
        MemoryLayout<RealmServiceCall>.stride + call.route.utf8.count + call.payloadBase64.utf8.count
            + (call.streamChunk?.id.utf8.count ?? 0)
    }

    private static func failure(_ id: UUID, code: String, _ message: String) -> RealmServiceReply {
        RealmServiceReply(id: id, failure: RealmServiceFailure(code: code, message: message))
    }
}
