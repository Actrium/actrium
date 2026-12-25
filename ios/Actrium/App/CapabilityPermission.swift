import Foundation
import React
import UIKit

@objc(CapabilityPermission)
final class CapabilityPermissionModule: NSObject {
    private static var pendingPrompts = Set<String>()

    @objc(requestGrant:capability:)
    func requestGrant(_ tabId: String, capability: String) {
        requestGrant(tabId, windowId: nil, capability: capability)
    }

    @objc(requestGrantInWindow:windowId:capability:)
    func requestGrantInWindow(_ tabId: String, windowId: String, capability: String) {
        requestGrant(tabId, windowId: windowId, capability: capability)
    }

    private func requestGrant(_ tabId: String, windowId: String?, capability: String) {
        DispatchQueue.main.async {
            let parsedWindowId: UUID?
            if let windowId {
                guard let id = UUID(uuidString: windowId) else { return }
                parsedWindowId = id
            } else {
                parsedWindowId = nil
            }
            guard let uuid = UUID(uuidString: tabId),
                  let viewModel = BrowserViewModel.instance(
                    windowId: parsedWindowId,
                    containingTabId: uuid
                  ),
                  let tab = viewModel.tabs.first(where: { $0.id == uuid }),
                  BrowserViewModel.isCapabilityPermissionRequestValid(
                    tab: tab, expectedReloadNonce: tab.reloadNonce, capability: capability
                  ) else {
                return
            }
            let requestedReloadNonce = tab.reloadNonce

            let promptKey = "\(viewModel.windowId.uuidString):\(uuid.uuidString):\(capability)"
            guard !Self.pendingPrompts.contains(promptKey),
                  let window = ActriumReactNativeHost.shared.cachedViewForTab(
                    tabId: uuid,
                    windowId: viewModel.windowId
                  )?.window,
                  let presenter = Self.presenter(in: window) else {
                return
            }
            Self.pendingPrompts.insert(promptKey)

            let trimmedAppId = tab.appId?.trimmingCharacters(in: .whitespacesAndNewlines)
            let defaultRequester = NSLocalizedString(
                "permission.capability.defaultRequester",
                value: "this application",
                comment: "Fallback requester name in capability permission prompt"
            )
            let requester = (trimmedAppId?.isEmpty == false) ? trimmedAppId! : defaultRequester
            let titleFormat = NSLocalizedString(
                "permission.capability.title",
                value: "Allow \"%@\" to use %@?",
                comment: "Title for capability permission prompt"
            )
            let alert = UIAlertController(
                title: String(format: titleFormat, requester, capability),
                message: NSLocalizedString(
                    "permission.capability.sessionOnlyMessage",
                    value: "This applies to the current session only.",
                    comment: "Message explaining session-only capability permission"
                ),
                preferredStyle: .alert
            )

            func complete(granted: Bool) {
                // The action handler runs before UIKit finishes dismissing the
                // alert. Commit afterwards so the resumed file picker has a
                // stable presenter.
                presenter.dismiss(animated: true) {
                    DispatchQueue.main.async {
                        viewModel.resolveCapabilityPermission(
                            tabId: uuid,
                            capability: capability,
                            granted: granted,
                            expectedReloadNonce: requestedReloadNonce
                        )
                        // Let the published revision update the root view props
                        // before another request for this capability can prompt.
                        DispatchQueue.main.async {
                            Self.pendingPrompts.remove(promptKey)
                        }
                    }
                }
            }

            let allowSessionTitle = NSLocalizedString(
                "permission.button.allowSession",
                value: "Allow This Session",
                comment: "Allow capability for current session"
            )
            let dontAllowTitle = NSLocalizedString(
                "permission.button.dontAllow",
                value: "Don't Allow",
                comment: "Deny capability permission"
            )
            alert.addAction(UIAlertAction(title: allowSessionTitle, style: .default) { _ in
                complete(granted: true)
            })
            alert.addAction(UIAlertAction(title: dontAllowTitle, style: .destructive) { _ in
                complete(granted: false)
            })
            presenter.present(alert, animated: true)
        }
    }

    private static func presenter(in window: UIWindow) -> UIViewController? {
        var controller = window.rootViewController
        while let presented = controller?.presentedViewController {
            controller = presented
        }
        return controller
    }

    @objc static func requiresMainQueueSetup() -> Bool { false }
}
