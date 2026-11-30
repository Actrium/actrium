import Foundation

@MainActor
public final class GuestLocalStorageClient {
    private enum RequestError: Error {
        case tooLarge
    }

    private let connection: IPCHelperConnection
    private let pending = IPCPendingRequests<GuestLocalStorageReply>(limit: 128)
    private var queuedSends = 0

    public init(connection: IPCHelperConnection) {
        self.connection = connection
    }

    public func send(
        _ call: GuestLocalStorageCall, tabId: String,
        reply: @escaping (GuestLocalStorageReply) -> Void
    ) {
        guard DispatchTime.now().uptimeNanoseconds < call.deadlineUptimeNanoseconds else {
            reply(.expiredBeforeStart(id: call.id))
            return
        }
        let id = call.id
        let timeout = GuestLocalStorageReply.timedOut(call)
        let deadline = DispatchTime(uptimeNanoseconds: call.deadlineUptimeNanoseconds)
        guard queuedSends < 128, let state = pending.register(
            id: id, tabId: tabId, deadline: deadline,
            timeout: { $0 ? timeout : .expiredBeforeStart(id: id) }, reply: reply
        ) else {
            reply(GuestLocalStorageReply(id: call.id, error: "Too many pending local storage operations."))
            return
        }
        queuedSends += 1
        do {
            try connection.enqueueHostEvent(
                name: GuestLocalStorageCall.requestEvent, tabId: tabId, retainedBytes: Self.retainedBytes(call)
            ) {
                guard state.canSend() else { return nil }
                return try Self.prepareJSON(call)
            } beginSend: {
                state.begin()
            } completion: { [weak self] error in
                DispatchQueue.main.async { [weak self] in self?.sendFinished(id: id, error: error) }
            }
        } catch {
            sendFinished(id: id, error: error)
        }
    }

    private nonisolated static func prepareJSON(_ call: GuestLocalStorageCall) throws -> String {
        let data = try JSONEncoder().encode(call)
        guard data.count <= call.operation.maxRequestBytes else { throw RequestError.tooLarge }
        return String(decoding: data, as: UTF8.self)
    }

    private static func retainedBytes(_ call: GuestLocalStorageCall) -> Int {
        let callBytes = MemoryLayout<GuestLocalStorageCall>.stride + call.key.utf8.count + (call.value?.utf8.count ?? 0)
        guard let replacement = call.replacement else { return callBytes }
        let removedBytes = replacement.remove.reduce(0) { $0 + MemoryLayout<String>.stride + $1.utf8.count }
        let writtenBytes = replacement.set.reduce(0) { total, item in
            total + MemoryLayout<GuestLocalStorageCall.Replacement.Item>.stride + item.key.utf8.count + item.value.utf8.count
        }
        return callBytes + removedBytes + writtenBytes + (replacement.expected?.utf8.count ?? 0)
    }

    private func sendFinished(id: UUID, error: Error?) {
        queuedSends -= 1
        guard let error else { return }
        if case RequestError.tooLarge = error {
            complete(GuestLocalStorageReply(id: id, error: "The local storage request is too large.", errorCode: .requestTooLarge))
        } else if case IPCError.sendQueueFull = error {
            complete(GuestLocalStorageReply(id: id, error: "Too many pending local storage operations."))
        } else {
            complete(GuestLocalStorageReply(id: id, error: "Could not send the local storage operation."))
        }
    }

    public func receive(json: String, tabId: String) {
        guard let reply = try? JSONDecoder().decode(GuestLocalStorageReply.self, from: Data(json.utf8)) else { return }
        pending.complete(id: reply.id, tabId: tabId, reply: reply)
    }

    private func complete(_ reply: GuestLocalStorageReply) {
        pending.complete(id: reply.id, reply: reply)
    }
}
