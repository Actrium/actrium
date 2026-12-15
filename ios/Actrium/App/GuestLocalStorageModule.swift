import Foundation
import React

/// iOS counterpart of the macOS `GuestLocalStorage` module
/// (`macos/ActriumViewService/GuestLocalStorageModule.swift`). The guest
/// renderer calls `perform(tabId, documentId, operation, inputJSON)`; the
/// document was minted by `GuestLocalStorageManager.prepare` when the tab's
/// props were built. Single-process: no IPC hop, the manager runs here.
@objc(GuestLocalStorage)
final class GuestLocalStorageModule: NSObject {
    private struct Input: Decodable {
        let key: String
        let value: String?
        let replacement: GuestLocalStorageCall.Replacement?
    }

    @objc(perform:documentId:operation:inputJSON:resolver:rejecter:)
    func perform(
        _ tabId: String,
        documentId: String,
        operation: String,
        inputJSON: String,
        resolver resolve: @escaping RCTPromiseResolveBlock,
        rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        guard let tab = UUID(uuidString: tabId),
              let document = UUID(uuidString: documentId),
              let operation = GuestLocalStorageCall.Operation(rawValue: operation),
              inputJSON.utf8.count <= operation.maxRequestBytes,
              let input = try? JSONDecoder().decode(Input.self, from: Data(inputJSON.utf8)) else {
            reject("invalid_local_storage_call", "Invalid local storage arguments.", nil)
            return
        }
        let call = GuestLocalStorageCall(
            id: UUID(), documentId: document, operation: operation, key: input.key, value: input.value,
            replacement: input.replacement
        )
        guard call.hasValidArguments else {
            reject("invalid_local_storage_call", "Invalid local storage arguments.", nil)
            return
        }
        Task { @MainActor in
            let reply = await GuestLocalStorageManager.shared.perform(call, tabId: tab)
            if let error = reply.error {
                reject(reply.errorCode?.rawValue ?? "local_storage_failed", error, nil)
            } else {
                do {
                    let data = try JSONEncoder().encode(reply.value)
                    resolve(String(decoding: data, as: UTF8.self))
                } catch {
                    reject("local_storage_failed", "Could not encode the local storage result.", nil)
                }
            }
        }
    }

    @objc static func requiresMainQueueSetup() -> Bool { false }
}
