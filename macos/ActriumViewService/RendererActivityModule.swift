import ActriumIPC
import Foundation
import React

@MainActor
final class RendererActivityClient {
    private struct Pending {
        let call: RendererActivityCall
        let tab: String
        let complete: (Result<String, Error>) -> Void
    }

    private let connection: IPCHelperConnection
    private var pending: [UUID: Pending] = [:]

    init(connection: IPCHelperConnection) { self.connection = connection }

    func begin(tab: String, key: Int, reply: @escaping (Result<String, Error>) -> Void) {
        let call = RendererActivityCall(id: UUID(), reloadKey: key)
        do {
            try send(RendererActivityCall.begin, call: call, tab: tab)
            pending[call.id] = Pending(call: call, tab: tab, complete: reply)
            DispatchQueue.main.asyncAfter(deadline: .now() + .seconds(5)) { [weak self] in
                guard let self, let request = pending.removeValue(forKey: call.id) else { return }
                do {
                    try send(RendererActivityCall.end, call: call, tab: tab)
                    request.complete(.failure(URLError(.timedOut)))
                } catch {
                    request.complete(.failure(error))
                }
            }
        } catch {
            reply(.failure(error))
        }
    }

    func receive(_ name: String, json: String, tab: String) -> Bool {
        guard name == RendererActivityCall.granted || name == RendererActivityCall.denied else { return false }
        guard let call = RendererActivityCall(json: json), let entry = pending[call.id],
              entry.tab == tab, entry.call == call else { return true }
        pending.removeValue(forKey: call.id)
        entry.complete(name == RendererActivityCall.granted ? .success(call.id.uuidString) : .failure(IPCError.notConnected))
        return true
    }

    func close(_ tab: String, preserving key: Int? = nil) {
        for entry in pending.values.filter({ $0.tab == tab && $0.call.reloadKey != key }) {
            pending.removeValue(forKey: entry.call.id)?.complete(.failure(IPCError.notConnected))
        }
    }

    func send(_ name: String, call: RendererActivityCall, tab: String) throws {
        try connection.sendHostEvent(name: name, userInfoJSON: call.encoded(), tabId: tab)
    }
}

@objc(RendererActivity)
final class RendererActivityModule: NSObject {
    @objc(begin:reloadKey:resolver:rejecter:)
    func begin(_ tab: String, reloadKey: NSNumber, resolver resolve: @escaping RCTPromiseResolveBlock,
               rejecter reject: @escaping RCTPromiseRejectBlock) {
        DispatchQueue.main.async {
            guard let client = RendererProcessController.activityClient(for: tab) else {
                reject("activity_unavailable", "The Front document has ended.", nil)
                return
            }
            client.begin(tab: tab, key: reloadKey.intValue) { result in
                switch result {
                case .success(let token): resolve(token)
                case .failure(let error): reject("activity_unavailable", "Could not start Front activity.", error)
                }
            }
        }
    }

    @objc(end:reloadKey:token:resolver:rejecter:)
    func end(_ tab: String, reloadKey: NSNumber, token: String, resolver resolve: @escaping RCTPromiseResolveBlock,
             rejecter reject: @escaping RCTPromiseRejectBlock) {
        DispatchQueue.main.async {
            guard let id = UUID(uuidString: token) else {
                reject("invalid_activity", "Invalid Front activity ID.", nil)
                return
            }
            do {
                try RendererProcessController.activityClient(for: tab)?.send(
                    RendererActivityCall.end, call: .init(id: id, reloadKey: reloadKey.intValue), tab: tab
                )
                resolve(nil)
            } catch {
                reject("activity_unavailable", "Could not finish Front activity.", error)
            }
        }
    }

    @objc static func requiresMainQueueSetup() -> Bool { false }
}
