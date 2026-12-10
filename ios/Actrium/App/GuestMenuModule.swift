import Foundation
import React
import UIKit

/// iOS counterpart of the macOS `GuestMenu` module
/// (`macos/ActriumViewService/GuestMenuModule.swift`). The guest renderer calls
/// `show(tabId, reloadKey, contentJSON)` when a `Select`/`Menu` is tapped; the
/// menu is presented natively and the chosen value is resolved back to JS.
@objc(GuestMenu)
final class GuestMenuModule: NSObject {
    private static let maxRequestBytes = 96 * 1024

    private struct Anchor: Codable {
        let x: Double
        let y: Double
        let width: Double
        let height: Double

        var isValid: Bool {
            [x, y, width, height].allSatisfy { $0.isFinite && abs($0) <= 100_000 }
                && width > 0 && height > 0
        }
    }

    private struct Item: Codable {
        let value: String
        let label: String
        let disabled: Bool?

        var isValid: Bool {
            (1...128).contains(value.utf8.count)
                && (1...160).contains(label.utf8.count)
                && label.rangeOfCharacter(from: .controlCharacters) == nil
        }
    }

    private struct Content: Codable {
        enum Component: String, Codable {
            case select = "Select"
            case menu = "Menu"
        }

        let component: Component
        let anchor: Anchor
        let items: [Item]
        let selectedValue: String?
    }

    /// Only one native menu may be on screen at a time.
    private static var isPresenting = false

    @objc(show:reloadKey:contentJSON:resolver:rejecter:)
    func show(
        _ tabId: String, reloadKey: NSNumber, contentJSON: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        guard contentJSON.utf8.count <= Self.maxRequestBytes,
              let content = try? JSONDecoder().decode(Content.self, from: Data(contentJSON.utf8)),
              reloadKey.intValue >= 0,
              content.anchor.isValid,
              (1...300).contains(content.items.count),
              content.items.allSatisfy(\.isValid),
              Set(content.items.map(\.value)).count == content.items.count,
              content.selectedValue.map({ value in content.items.contains { $0.value == value } }) ?? true,
              let tabUUID = UUID(uuidString: tabId) else {
            reject("invalid_guest_menu", "Invalid menu arguments.", nil)
            return
        }

        DispatchQueue.main.async {
            guard !Self.isPresenting,
                  let viewModel = BrowserViewModel.instance(
                    containingTabId: tabUUID, reloadNonce: reloadKey.intValue
                  ),
                  let rootView = ActriumReactNativeHost.shared.cachedViewForTab(
                    tabId: tabUUID, windowId: viewModel.windowId
                  ),
                  let window = rootView.window,
                  let presenter = Self.presenter(in: window) else {
                reject("guest_menu_failed", "A menu is already open or the tab is unavailable.", nil)
                return
            }
            Self.present(
                content: content, tabId: tabUUID, reloadKey: reloadKey.intValue,
                in: rootView, presenter: presenter, resolve: resolve, reject: reject
            )
        }
    }

    @MainActor
    private static func present(
        content: Content, tabId: UUID, reloadKey: Int,
        in rootView: UIView, presenter: UIViewController,
        resolve: @escaping RCTPromiseResolveBlock, reject: @escaping RCTPromiseRejectBlock
    ) {
        isPresenting = true
        var didResolve = false
        let finish: (String?) -> Void = { value in
            guard !didResolve else { return }
            didResolve = true
            isPresenting = false
            resolve(value)
        }

        let alert = UIAlertController(title: nil, message: nil, preferredStyle: .actionSheet)
        for item in content.items {
            let title = content.component == .select && item.value == content.selectedValue
                ? "✓ \(item.label)"
                : item.label
            let action = UIAlertAction(title: title, style: .default) { _ in
                // The tab may have been closed or replaced while the menu was up.
                guard BrowserViewModel.instance(containingTabId: tabId, reloadNonce: reloadKey) != nil else {
                    finish(nil)
                    return
                }
                finish(item.value)
            }
            action.isEnabled = item.disabled != true
            alert.addAction(action)
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { _ in finish(nil) })

        if let popover = alert.popoverPresentationController {
            popover.sourceView = rootView
            let rect = CGRect(
                x: content.anchor.x, y: content.anchor.y,
                width: content.anchor.width, height: content.anchor.height
            ).intersection(rootView.bounds)
            popover.sourceRect = rect.isNull || rect.isEmpty ? rootView.bounds : rect
        }

        presenter.present(alert, animated: true) {
            // If presentation was refused, unblock the caller instead of hanging.
            if alert.presentingViewController == nil {
                finish(nil)
            }
        }
    }

    @MainActor
    private static func presenter(in window: UIWindow) -> UIViewController? {
        var controller = window.rootViewController
        while let presented = controller?.presentedViewController {
            controller = presented
        }
        return controller
    }

    @objc static func requiresMainQueueSetup() -> Bool { false }
}
