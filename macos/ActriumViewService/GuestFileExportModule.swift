import ActriumIPC
import Foundation
import React

@objc(GuestFileExport)
final class GuestFileExportModule: NSObject {
    @objc(save:reloadKey:request:resolver:rejecter:)
    func save(
        _ tabId: String, reloadKey: NSNumber, request: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        let call: GuestFileExportCall
        do {
            call = try GuestFileExportCall(reloadKey: reloadKey.intValue, request: request)
        } catch {
            reject("invalid_file_export", "Invalid export request.", error)
            return
        }
        DispatchQueue.main.async {
            RendererProcessController.saveFile(call, tabId: tabId) { response in
                if let error = response.error {
                    reject("file_export_failed", error, nil)
                } else {
                    resolve(["saved": response.saved])
                }
            }
        }
    }

    @objc static func requiresMainQueueSetup() -> Bool { false }
}
