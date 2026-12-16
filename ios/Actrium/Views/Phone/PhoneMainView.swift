import SwiftUI
import ActriumCore

private enum PhoneTabNotificationContract {
    static let systemAppType = RuntimeBridgeContract.systemAppType
    static let tabId = RuntimeBridgeContract.tabId
}

/// iPhone shell.
///
/// Mirrors the macOS window's structure — a content area with page chrome and a
/// tab switcher — relocated for iOS: the toolbar sits at the bottom (Safari
/// style) and the tab switcher is presented over the page.
struct PhoneMainView: View {
    @ObservedObject var viewModel: BrowserViewModel
    @ObservedObject var historyVM: HistoryViewModel

    /// History rows fetched for the start page; enough to fill several day
    /// folds, where the tiles needed only a couple of rows.
    static let startPageHistoryLimit = 120

    @State private var isTabSwitcherPresented = false
    /// Favorites shown on the phone start page; loaded on the page's appear so
    /// the body itself never reads the database.
    @State private var startPageBookmarks: [AppleBrowserBookmarkItem] = []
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
                        bookmarks: startPageBookmarks,
                        historyItems: historyVM.recentItems,
                        onOpen: { url in
                            viewModel.openHistoryEntry(url)
                        },
                        onOpenInNewTab: { url in
                            viewModel.openHistoryEntry(url, inNewTab: true)
                        },
                        onDeleteBookmark: { address in
                            _ = BrowserDataRepository.shared.deleteBookmark(address: address)
                            viewModel.refreshBookmarks()
                            startPageBookmarks = BrowserDataRepository.shared.loadBookmarks(limit: 24)
                        },
                        onDeleteHistory: { item in
                            historyVM.deleteItem(item, limit: Self.startPageHistoryLimit)
                        }
                    )
                    .id(tab.id)
                    .onAppear {
                        startPageBookmarks = BrowserDataRepository.shared.loadBookmarks(limit: 24)
                        historyVM.loadRecent(limit: Self.startPageHistoryLimit)
                    }
                } else {
                    // Web pages, Guest pages and the Library pages reached from
                    // an address (`about:bookmarks` / `about:history`) fill the
                    // screen like Safari: content runs under the status bar and
                    // the floating bottom controls. Only the container safe area
                    // is ignored so keyboard avoidance still works while
                    // editing the address.
                    PhoneBrowserView(tab: tab, viewModel: viewModel, historyVM: historyVM)
                        .id(tab.id)
                        .ignoresSafeArea(.container, edges: .all)
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            PhoneSafariToolbar(
                tab: currentTab,
                viewModel: viewModel,
                onTabs: presentTabSwitcher
            )
            // Only the start page stops above this inset, so paint it with the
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
