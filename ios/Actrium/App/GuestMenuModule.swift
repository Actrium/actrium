import Foundation
import React
import UIKit

/// iOS counterpart of the macOS `GuestMenu` module
/// (`macos/ActriumViewService/GuestMenuModule.swift`). The guest renderer calls
/// `show(tabId, reloadKey, contentJSON)` when a `Select`/`Menu` is tapped; the
/// menu is presented natively and the chosen value is resolved back to JS.
/// `showInWindow` additionally carries the originating window's ID: restored
/// tabs can share both their tab UUID and reload nonce across iPad windows,
/// so the window ID is what routes the menu to the window that was tapped.
@objc(GuestMenu)
final class GuestMenuModule: NSObject {
    private static let maxRequestBytes = 96 * 1024

    // fileprivate rather than private: GuestMenuPresentation below reads the
    // decoded content, and nested private types are visible only inside their
    // enclosing type (and its same-file extensions).
    fileprivate struct Anchor: Codable {
        let x: Double
        let y: Double
        let width: Double
        let height: Double

        var isValid: Bool {
            [x, y, width, height].allSatisfy { $0.isFinite && abs($0) <= 100_000 }
                && width > 0 && height > 0
        }
    }

    fileprivate struct Item: Codable {
        let value: String
        let label: String
        let disabled: Bool?

        var isValid: Bool {
            (1...128).contains(value.utf8.count)
                && (1...160).contains(label.utf8.count)
                && label.rangeOfCharacter(from: .controlCharacters) == nil
        }
    }

    fileprivate struct Content: Codable {
        enum Component: String, Codable {
            case select = "Select"
            case menu = "Menu"
        }

        enum Theme: String, Codable {
            case light
            case dark
        }

        let component: Component
        let anchor: Anchor
        let items: [Item]
        let selectedValue: String?
        let theme: Theme?
    }

    /// Only one native menu may be on screen at a time. Holding the live
    /// presentation (instead of a bare flag) lets every exit path — action,
    /// popover dismissal, originating-window close — settle its promise and
    /// release the slot.
    @MainActor private static var activePresentation: GuestMenuPresentation?

    @objc(show:reloadKey:contentJSON:resolver:rejecter:)
    func show(
        _ tabId: String, reloadKey: NSNumber, contentJSON: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        show(tabId, reloadKey: reloadKey, contentJSON: contentJSON, windowId: nil,
             resolver: resolve, rejecter: reject)
    }

    @objc(showInWindow:reloadKey:contentJSON:windowId:resolver:rejecter:)
    func showInWindow(
        _ tabId: String, reloadKey: NSNumber, contentJSON: String, windowId: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        guard let windowUUID = UUID(uuidString: windowId) else {
            reject("invalid_guest_menu", "Invalid menu arguments.", nil)
            return
        }
        show(tabId, reloadKey: reloadKey, contentJSON: contentJSON, windowId: windowUUID,
             resolver: resolve, rejecter: reject)
    }

    private func show(
        _ tabId: String, reloadKey: NSNumber, contentJSON: String, windowId: UUID?,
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
            // A stale presentation whose alert is already gone (removed
            // programmatically without any callback) must not block new menus
            // forever; settle it before deciding the slot is busy.
            if let active = Self.activePresentation, active.alert?.presentingViewController == nil {
                active.settle(with: nil)
            }
            guard Self.activePresentation == nil,
                  let viewModel = BrowserViewModel.instance(
                    windowId: windowId, containingTabId: tabUUID, reloadNonce: reloadKey.intValue
                  ),
                  let rootView = ActriumReactNativeHost.shared.cachedViewForTab(
                    tabId: tabUUID, windowId: viewModel.windowId
                  ),
                  let window = rootView.window,
                  let presenter = Self.presenter(in: window),
                  presenter.view.window != nil,
                  // During another UIKit transition the presenter still has a
                  // window, but UIKit declines a new presentation outright.
                  !presenter.isBeingDismissed,
                  !presenter.isBeingPresented else {
                reject("guest_menu_failed", "A menu is already open or the tab is unavailable.", nil)
                return
            }
            let presentation = GuestMenuPresentation(
                tabId: tabUUID, reloadKey: reloadKey.intValue, windowId: windowId,
                resolve: resolve, reject: reject
            )
            presentation.onSettle = { Self.activePresentation = nil }
            Self.activePresentation = presentation
            presentation.present(content: content, in: rootView, presenter: presenter, window: window)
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

/// One on-screen guest menu. Settles its JS promise exactly once, whichever
/// way the presentation ends: an item/cancel action, an iPad popover dismissed
/// by tapping outside, or the originating window closing (which removes the
/// alert without running any action handler).
@MainActor
private final class GuestMenuPresentation: NSObject, UIAdaptivePresentationControllerDelegate {
    private let tabId: UUID
    private let reloadKey: Int
    private let windowId: UUID?
    private let resolve: RCTPromiseResolveBlock
    private let reject: RCTPromiseRejectBlock
    private var settled = false
    private var observers: [NSObjectProtocol] = []
    private(set) weak var alert: UIAlertController?
    var onSettle: () -> Void = {}

    init(tabId: UUID, reloadKey: Int, windowId: UUID?,
         resolve: @escaping RCTPromiseResolveBlock, reject: @escaping RCTPromiseRejectBlock) {
        self.tabId = tabId
        self.reloadKey = reloadKey
        self.windowId = windowId
        self.resolve = resolve
        self.reject = reject
    }

    func present(content: GuestMenuModule.Content, in rootView: UIView, presenter: UIViewController, window: UIWindow) {
        let alert = UIAlertController(title: nil, message: nil, preferredStyle: .actionSheet)
        if let theme = content.theme {
            alert.overrideUserInterfaceStyle = theme == .dark ? .dark : .light
        }
        for item in content.items {
            let title = content.component == .select && item.value == content.selectedValue
                ? "✓ \(item.label)"
                : item.label
            let action = UIAlertAction(title: title, style: .default) { [weak self] _ in
                self?.choose(item.value)
            }
            action.isEnabled = item.disabled != true
            alert.addAction(action)
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { [weak self] _ in
            self?.settle(with: nil)
        })

        if let popover = alert.popoverPresentationController {
            popover.sourceView = rootView
            let rect = CGRect(
                x: content.anchor.x, y: content.anchor.y,
                width: content.anchor.width, height: content.anchor.height
            ).intersection(rootView.bounds)
            popover.sourceRect = rect.isNull || rect.isEmpty ? rootView.bounds : rect
        }

        self.alert = alert
        // iPad: tapping outside the popover dismisses it without an action.
        alert.presentationController?.delegate = self

        // Closing the originating window removes the alert without running any
        // action handler; observe the window's lifecycle so the pending request
        // is released and the next menu can open.
        if let scene = window.windowScene {
            observers.append(NotificationCenter.default.addObserver(
                forName: UIScene.didDisconnectNotification, object: scene, queue: nil
            ) { [weak self] _ in
                DispatchQueue.main.async { self?.invalidate() }
            })
        }
        observers.append(NotificationCenter.default.addObserver(
            forName: UIWindow.didBecomeHiddenNotification, object: window, queue: nil
        ) { [weak self] _ in
            DispatchQueue.main.async { self?.invalidate() }
        })

        presenter.present(alert, animated: true) { [weak self, weak alert] in
            if alert?.presentingViewController == nil {
                self?.failRefused()
            }
        }
        // UIKit declines a presentation requested during another transition
        // even when the presenter is in a window, and the completion above
        // gives no reliable failure signal. A normal present() establishes
        // the presenting relationship synchronously, so check it directly:
        // missing on the next runloop turn (with a short grace period for an
        // in-flight transition) means refused. Settle now — waiting for the
        // next menu request would leave the JS control pending and unable to
        // retry the same control.
        DispatchQueue.main.async { [weak self, weak alert] in
            guard alert?.presentingViewController == nil else { return }
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { [weak self, weak alert] in
                if alert?.presentingViewController == nil {
                    self?.failRefused()
                }
            }
        }
    }

    private func failRefused() {
        fail("guest_menu_failed", "The menu could not be presented.")
    }

    private func choose(_ value: String) {
        // The tab may have been closed or replaced while the menu was up;
        // validate against the originating window only, never whichever
        // window happens to hold the same restored tab UUID.
        guard BrowserViewModel.instance(windowId: windowId, containingTabId: tabId, reloadNonce: reloadKey) != nil else {
            settle(with: nil)
            return
        }
        settle(with: value)
    }

    /// The originating window went away: drop the alert and release the menu.
    private func invalidate() {
        alert?.dismiss(animated: false)
        settle(with: nil)
    }

    func settle(with value: String?) {
        guard !settled else { return }
        settled = true
        tearDown()
        resolve(value)
    }

    private func fail(_ code: String, _ message: String) {
        guard !settled else { return }
        settled = true
        tearDown()
        reject(code, message, nil)
    }

    private func tearDown() {
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        observers = []
        alert?.presentationController?.delegate = nil
        onSettle()
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        settle(with: nil)
    }
}
