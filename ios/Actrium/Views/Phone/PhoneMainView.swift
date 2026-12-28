import SwiftUI
import UIKit.UIGestureRecognizerSubclass
import ActriumCore

private enum PhoneTabNotificationContract {
    static let systemAppType = RuntimeBridgeContract.systemAppType
    static let tabId = RuntimeBridgeContract.tabId
}

/// iPhone shell.
///
/// Mirrors the macOS window's structure — a content area with page chrome and a
/// tab switcher — adapted for iOS: the floating toolbar sits at the top and the
/// tab switcher is presented over the page.
struct PhoneMainView: View {
    @ObservedObject var viewModel: BrowserViewModel
    @ObservedObject var historyVM: HistoryViewModel

    /// History rows fetched for the start page; enough to fill several day
    /// folds, where the tiles needed only a couple of rows.
    static let startPageHistoryLimit = 120

    @State private var isTabSwitcherPresented = false
    @State private var isEditingAddress = false
    @State private var addressCapsuleFrame: CGRect = .zero
    @Namespace private var animation

    private var currentTab: Tab? {
        viewModel.currentTab
    }

    var body: some View {
        ZStack {
            ActriumTheme.workspaceBackground
                .ignoresSafeArea()

            if let tab = currentTab {
                // A fresh tab with no address yet renders the phone start page
                // (Favorites / History switcher over a four-column tile grid)
                // instead of the blank RN shell, mirroring the macOS shell.
                if tab.isPhoneStartPage {
                    PhoneStartPageView(
                        bookmarks: Array(viewModel.bookmarks.prefix(24)),
                        historyItems: historyVM.recentItems,
                        onOpen: { url in
                            viewModel.openHistoryEntry(url, groupId: tab.groupId)
                        },
                        onOpenInNewTab: { url in
                            viewModel.openHistoryEntry(url, inNewTab: true, groupId: tab.groupId)
                        },
                        onDeleteBookmark: { address in
                            _ = viewModel.deleteBookmark(address: address)
                        },
                        onDeleteHistory: { item in
                            historyVM.deleteItem(item, limit: Self.startPageHistoryLimit)
                        }
                    )
                    .id(tab.id)
                    .onAppear {
                        viewModel.refreshBookmarks()
                        historyVM.loadRecent(limit: Self.startPageHistoryLimit)
                    }
                } else {
                    // Web pages, Guest pages and the Library pages reached from
                    // an address (`about:bookmarks` / `about:history`) fill the
                    // screen like Safari: content runs under the status bar,
                    // the floating top controls, and the home indicator. Only
                    // the container safe area is ignored so keyboard avoidance
                    // still works while editing the address.
                    PhoneBrowserView(tab: tab, viewModel: viewModel, historyVM: historyVM)
                        .id(tab.id)
                        .ignoresSafeArea(.container, edges: .all)
                }
            }
        }
        .background {
            // Observe window touches without consuming them so tapping an input
            // inside a Realm card or WebView focuses it on the first tap while
            // still collapsing the top address bar.
            PhoneOutsideTouchMonitor(
                isActive: isEditingAddress,
                excludedGlobalFrame: addressCapsuleFrame
            ) {
                isEditingAddress = false
            }
        }
        .safeAreaInset(edge: .top, spacing: 0) {
            PhoneSafariToolbar(
                tab: currentTab,
                viewModel: viewModel,
                isEditingAddress: $isEditingAddress,
                addressCapsuleFrame: $addressCapsuleFrame,
                onTabs: presentTabSwitcher
            )
            // Only the start page stops below this inset, so paint it with the
            // workspace colour instead of leaving the window's black behind the
            // floating toolbar. Web, Guest and Library pages run behind the
            // toolbar themselves, so they stay transparent.
            .background(currentTab?.isPhoneStartPage == true ? ActriumTheme.workspaceBackground : Color.clear)
        }
        .fullScreenCover(isPresented: $isTabSwitcherPresented) {
            // The switcher draws its own search/overflow and new-tab/segment/done
            // bars, so it is not wrapped in a navigation container.
            PhoneTabListView(
                viewModel: viewModel,
                historyVM: historyVM,
                animation: animation,
                onSelect: { tab in
                    viewModel.switchToTab(id: tab.id)
                    isTabSwitcherPresented = false
                },
                onDone: {
                    isTabSwitcherPresented = false
                }
            )
        }
        .onAppear {
            // Launching with no tab at all — nothing restored to an address —
            // lands on the start page rather than an empty shell: open a fresh
            // tab, which renders the start page until an address is entered.
            // Defer one runloop tick so a cold-launch universal link can claim
            // the launch instead: it sets currentTabId during scene connection,
            // and this re-check then finds a tab and creates nothing — no
            // stray blank tab next to the linked one. addNewTab already focuses
            // and saves; no switchToTab needed.
            DispatchQueue.main.async {
                if viewModel.currentTab == nil {
                    viewModel.addNewTab()
                }
            }
        }
        .onChange(of: viewModel.currentTabId) { _, newValue in
            isEditingAddress = false
            viewModel.fullscreenTabId = newValue
        }
        // A cached Guest root survives the switcher, so forward the visible
        // tab's foreground state explicitly instead of relying on SwiftUI's
        // disappear lifecycle, which differs between sheets and covers.
        .onChange(of: isTabSwitcherPresented) { _, presented in
            guard let tab = currentTab, !tab.isWebPage else { return }
            ActriumReactNativeHost.shared.updateTabForeground(
                tabId: tab.id,
                windowId: viewModel.windowId,
                isForeground: !presented
            )
        }
        .onReceive(NotificationCenter.default.publisher(for: .exitFullscreenFromRN)) { _ in
            // RN requests to leave the page: on iOS that surface is the tab switcher.
            // Capture the page first so the card shows fresh content.
            if let tab = currentTab, !tab.title.isEmpty {
                viewModel.skipNextDisappearSnapshot = true
                takeSnapshot(for: tab) {
                    isTabSwitcherPresented = true
                }
            } else {
                isTabSwitcherPresented = true
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: .exitSearchFromRN)) { _ in
            isTabSwitcherPresented = true
        }
        .onReceive(NotificationCenter.default.publisher(for: .switchPhoneTabFromRN)) { notification in
            guard let systemAppType = notification.userInfo?[PhoneTabNotificationContract.systemAppType] as? String,
                  let type = SystemTabType(rawValue: systemAppType) else {
                return
            }
            // System pages open as tabs, mirroring the macOS shell.
            let tab = viewModel.openSystemTab(type)
            viewModel.switchToTab(id: tab.id)
            isTabSwitcherPresented = false
        }
        .onReceive(NotificationCenter.default.publisher(for: .openTabFullscreenFromRN)) { notification in
            if let tabIdString = notification.userInfo?[PhoneTabNotificationContract.tabId] as? String,
               let tabId = UUID(uuidString: tabIdString),
               viewModel.tabs.contains(where: { $0.id == tabId }) {
                viewModel.switchToTab(id: tabId)
                isTabSwitcherPresented = false
            }
        }
        .onOpenURL { url in
            handleUniversalLink(url)
        }
    }

    // MARK: - Tab switcher

    private func presentTabSwitcher() {
        isEditingAddress = false
        if let tab = currentTab, !tab.title.isEmpty {
            takeSnapshot(for: tab) {
                isTabSwitcherPresented = true
            }
        } else {
            isTabSwitcherPresented = true
        }
    }

    /// Processing generic links: matching Actrium Create new pagemark and open full screen when a domain name is created
    private func handleUniversalLink(_ url: URL) {
        guard let appId = ActriumUniversalLink.appId(from: url) else { return }

        // Create a new page sign, which will appId Import RN Side
        let newTab = Tab(
            title: TM.active.blackTab(),
            appId: appId
        )
        // A cold launch can race the deferred welcome tab: onOpenURL may find
        // the fresh start-page tab already converted to the Bookmarks Library
        // page. Reuse that untouched placeholder instead of appending a second
        // tab, otherwise the strip keeps a stray Bookmarks tab next to the
        // linked app.
        viewModel.adoptUniversalLinkTab(newTab)
        isTabSwitcherPresented = false
    }

    /// Capture the current tab's snapshot for its switcher card.
    private func takeSnapshot(for tab: Tab, completion: @escaping () -> Void) {
        // Delay a frame so the capture sees the settled view, then mirror the
        // macOS rule: the tab's own content view, no cropping.
        DispatchQueue.main.async {
            viewModel.captureTabSnapshot(for: tab.id)
            completion()
        }
    }
}

/// Pass-through window touch observer used while the top address bar is in
/// editing mode. Unlike a transparent SwiftUI backdrop, it never swallows
/// touches, so tapping a `TextInput` inside a Realm card or WebView focuses it
/// immediately on the first tap while tapping or scrolling elsewhere dismisses
/// the address bar.
private struct PhoneOutsideTouchMonitor: UIViewRepresentable {
    var isActive: Bool
    var excludedGlobalFrame: CGRect
    var onOutsideTouch: () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            excludedGlobalFrame: excludedGlobalFrame,
            onOutsideTouch: onOutsideTouch
        )
    }

    func makeUIView(context: Context) -> ObserverView {
        let view = ObserverView()
        view.isUserInteractionEnabled = false
        view.backgroundColor = .clear
        view.onWindowChange = { [weak coordinator = context.coordinator] window in
            coordinator?.attach(to: window)
        }
        return view
    }

    func updateUIView(_ uiView: ObserverView, context: Context) {
        let coordinator = context.coordinator
        coordinator.excludedGlobalFrame = excludedGlobalFrame
        coordinator.onOutsideTouch = onOutsideTouch
        coordinator.isActive = isActive
        coordinator.attach(to: uiView.window)
    }

    static func dismantleUIView(_ uiView: ObserverView, coordinator: Coordinator) {
        coordinator.detach()
    }

    final class ObserverView: UIView {
        var onWindowChange: ((UIWindow?) -> Void)?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            onWindowChange?(window)
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var excludedGlobalFrame: CGRect
        var onOutsideTouch: () -> Void
        var isActive: Bool = false {
            didSet {
                recognizer?.isEnabled = isActive
            }
        }

        private weak var attachedWindow: UIWindow?
        private var recognizer: PhoneAddressOutsideTouchRecognizer?

        init(excludedGlobalFrame: CGRect, onOutsideTouch: @escaping () -> Void) {
            self.excludedGlobalFrame = excludedGlobalFrame
            self.onOutsideTouch = onOutsideTouch
            super.init()
        }

        func attach(to window: UIWindow?) {
            guard attachedWindow !== window else {
                recognizer?.isEnabled = isActive
                return
            }
            detach()
            guard let window else { return }

            let gesture = PhoneAddressOutsideTouchRecognizer(
                isPointExcluded: { [weak self] point in
                    guard let self else { return true }
                    return PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(
                        point,
                        in: self.excludedGlobalFrame
                    )
                },
                onOutsideInteraction: { [weak self] in
                    guard let self, self.isActive else { return }
                    self.onOutsideTouch()
                }
            )
            gesture.delegate = self
            gesture.isEnabled = isActive
            window.addGestureRecognizer(gesture)
            attachedWindow = window
            recognizer = gesture
        }

        func detach() {
            if let recognizer, let attachedWindow {
                attachedWindow.removeGestureRecognizer(recognizer)
            }
            recognizer = nil
            attachedWindow = nil
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            true
        }
    }
}

enum PhoneAddressOutsideTouchPolicy {
    static func isPointInsideExcludedCapsule(_ point: CGPoint, in rect: CGRect) -> Bool {
        guard !rect.isEmpty else { return false }
        return Capsule().path(in: rect).contains(point)
    }
}

class PhoneAddressOutsideTouchRecognizer: UIGestureRecognizer {
    private let isPointExcluded: (CGPoint) -> Bool
    private let onOutsideInteraction: () -> Void
    private var trackedTouch: UITouch?
    private var touchStartLocation: CGPoint = .zero
    private var didTriggerForCurrentTouch = false

    init(
        isPointExcluded: @escaping (CGPoint) -> Bool,
        onOutsideInteraction: @escaping () -> Void
    ) {
        self.isPointExcluded = isPointExcluded
        self.onOutsideInteraction = onOutsideInteraction
        super.init(target: nil, action: nil)
        cancelsTouchesInView = false
        delaysTouchesBegan = false
        delaysTouchesEnded = false
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        super.touchesBegan(touches, with: event)
        guard trackedTouch == nil, let touch = touches.first, let window = view as? UIWindow else {
            return
        }
        let location = touch.location(in: window)
        if isPointExcluded(location) {
            state = .failed
            return
        }
        trackedTouch = touch
        touchStartLocation = location
        didTriggerForCurrentTouch = false
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
        super.touchesMoved(touches, with: event)
        guard let trackedTouch,
              touches.contains(trackedTouch),
              !didTriggerForCurrentTouch,
              let window = view as? UIWindow else {
            return
        }
        let current = trackedTouch.location(in: window)
        let dx = current.x - touchStartLocation.x
        let dy = current.y - touchStartLocation.y
        if hypot(dx, dy) >= 10 {
            didTriggerForCurrentTouch = true
            onOutsideInteraction()
            state = .ended
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
        super.touchesEnded(touches, with: event)
        guard let trackedTouch, touches.contains(trackedTouch) else { return }
        let shouldTrigger = !didTriggerForCurrentTouch
        didTriggerForCurrentTouch = true
        state = .ended
        if shouldTrigger {
            // Defer one runloop tick so an interactive target (such as a
            // Realm TextInput or WebView input) can claim first responder
            // smoothly without dropping the keyboard.
            DispatchQueue.main.async { [weak self] in
                self?.onOutsideInteraction()
            }
        }
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) {
        super.touchesCancelled(touches, with: event)
        if let trackedTouch, touches.contains(trackedTouch) {
            state = .failed
        }
    }

    override func reset() {
        super.reset()
        trackedTouch = nil
        touchStartLocation = .zero
        didTriggerForCurrentTouch = false
    }
}
