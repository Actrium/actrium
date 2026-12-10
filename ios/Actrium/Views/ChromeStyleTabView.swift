//
//  ChromeStyleTabView.swift
//  Actrium
//
//  Chrome-style tab grid view for iPad
//  - Adaptive grid columns based on container width
//  - Zoom transition between overview and focused modes via .sheet
//

import SwiftUI
import Kingfisher
import ActriumShellUI
import ActriumCore

private enum ChromeTabNotificationContract {
    static let systemAppType = RuntimeBridgeContract.systemAppType
    static let additionalProps = "additionalProps"
    static let tabId = RuntimeBridgeContract.tabId
}

// MARK: - Chrome Style Tab View
struct ChromeStyleTabView: View {
    @ObservedObject var viewModel: BrowserViewModel
    @ObservedObject var historyVM: HistoryViewModel
    
    @State private var focusedTab: Tab?
    @Namespace private var animation
    
    @State private var windowSize: CGSize = .zero

    var body: some View {
        GeometryReader { geometry in
            overviewView
                .background(ShellTheme.overviewCanvas.dynamic)
                .fullScreenCover(item: $focusedTab) { tab in
                    focusSheetContent(tab: tab)
                        .ignoresSafeArea(.all, edges: .bottom)
                        .interactiveDismissDisabled(true)
                        .asNavigationTransition(id: viewModel.currentTabId ?? tab.id, in: animation)
                }
                .onAppear {
                    // Launching with no tab at all lands on a fresh tab in
                    // focus mode — the same entry the macOS shell and the
                    // phone shell use — instead of an empty switcher.
                    if viewModel.currentTab == nil {
                        let newTab = viewModel.addNewTab()
                        viewModel.switchToTab(id: newTab.id)
                    }
                    syncFocusedTabWithActriumMode()
                    updateWindowState(size: geometry.size)
                }
                .onChange(of: viewModel.actriumMode) { oldValue, newValue in
                    handleActriumModeChange(newValue)
                }
                // macOS timing: a tab whose content settled (address change,
                // RN update) re-captures 0.5s later, after rendering settles,
                // so the next overview shows current content.
                .onReceive(NotificationCenter.default.publisher(for: .tabUpdatedFromNative)) { notification in
                    guard let info = notification.userInfo,
                          let tabIdStr = info[ChromeTabNotificationContract.tabId] as? String,
                          let tabId = UUID(uuidString: tabIdStr),
                          let focused = focusedTab, focused.id == tabId else { return }
                    Task { @MainActor in
                        try? await Task.sleep(nanoseconds: 500_000_000)
                        guard focusedTab?.id == tabId else { return }
                        viewModel.captureTabSnapshot(for: tabId)
                    }
                }
                .onChange(of: viewModel.tabs.count) { oldValue, newValue in
                    handleTabsCountChange()
                }
                .background(
                    WindowAccessor { window in
                        let screenBounds = window.screen.bounds
                        let windowBounds = window.bounds
                        
                        viewModel.multipleWindowMode =
                        abs(screenBounds.width - windowBounds.width) < 1 &&
                        abs(screenBounds.height - windowBounds.height) < 1
                        
                    }
                )
                .onChange(of: geometry.size) { _, newSize in
                    updateWindowState(size: newSize)
                }
        }
    }
    
    private func updateWindowState(size: CGSize) {
        windowSize = size
    }

    private var overviewView: some View {
        ChromeTabOverviewView(
            viewModel: viewModel,
            historyVM: historyVM,
            animation: animation,
            onSelectTab: { tabId in
                guard let tab = viewModel.tabs.first(where: { $0.id == tabId }) else { return }
                viewModel.currentTabId = tabId
                viewModel.actriumMode = .focus(tabId: tabId)
                focusedTab = tab
            },
            onNewTab: {
                let newTab = viewModel.addNewTab(deferAppend: true)
                viewModel.currentTabId = newTab.id
                viewModel.actriumMode = .focus(tabId: newTab.id)
                focusedTab = newTab
            },
            onCloseTab: { tabId in
                viewModel.closeTab(id: tabId)
            }
        )
        .background(Color.black)
    }

    private func focusSheetContent(tab: Tab) -> some View {
        ChromeTabFocusView(
            initialTabId: tab.id,
            viewModel: viewModel,
            historyVM: historyVM,
            onBackToOverview: {
                // Intercept the current before exiting tab Scatter of Content Area
                if let currentTab = viewModel.tabs.first(where: { $0.id == viewModel.currentTabId }), !currentTab.title.isEmpty {
                    // Back Overview Clear Current Before tab Unread State
                    viewModel.clearUnread(for: currentTab.id)
                    takeSnapshot(for: currentTab) {
                        viewModel.actriumMode = .overview
                        focusedTab = nil
                    }
                } else {
                    viewModel.actriumMode = .overview
                    focusedTab = nil
                }
            }
        )
        .onAppear {
            // fullScreenCover After popup, will pending Add a new tab to the list
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
                viewModel.commitPendingNewTab()
            }
        }
    }

    private func syncFocusedTabWithActriumMode() {
        if case .focus(let tabId) = viewModel.actriumMode,
           let tab = viewModel.tabs.first(where: { $0.id == tabId }) {
            focusedTab = tab
        }
    }

    private func handleActriumModeChange(_ newValue: ActriumMode) {
        switch newValue {
        case .overview:
            // macOS rule: screen the focused tab before it leaves, so the
            // overview card carries the page the user just left — no async
            // window in which the card falls back to the plain plate.
            if let leaving = focusedTab, leaving.url != nil {
                viewModel.captureTabSnapshot(for: leaving.id)
            }
            focusedTab = nil
        case .focus(let tabId):
            // Only from overview Enter focus Time Settings focusedTab(Eject) sheet)
            // focus Inner Switch tab .. should not be updated. focusedTabAvoid sheet Put it away and pop up again.
            if focusedTab == nil {
                // Priority tabs List Find, second from pendingNewTab Find (New) Tab Other Organiser
                let tab = viewModel.tabs.first(where: { $0.id == tabId }) ?? viewModel.pendingNewTab
                if let tab = tab, tab.id == tabId {
                    focusedTab = tab
                }
            }
        }
    }

    private func handleTabsCountChange() {
        // Close Last tab , switch to Overview
        if viewModel.tabs.isEmpty {
            viewModel.actriumMode = .overview
            focusedTab = nil
        }
    }

    /// Intercept Current tab Scattered photos of content areas (content area only, excluding navigation bars)
    private func takeSnapshot(for tab: Tab, completion: @escaping () -> Void) {
        DispatchQueue.main.async {
            defer { completion() }

            let window = UIApplication.shared.connectedScenes
                .filter { $0.activationState == .foregroundActive }
                .compactMap { $0 as? UIWindowScene }
                .first?.windows
                .filter { $0.isKeyWindow }.first

            guard let window = window else { return }

            let renderer = UIGraphicsImageRenderer(bounds: window.bounds)
            let fullImage = renderer.image { context in
                window.drawHierarchy(in: window.bounds, afterScreenUpdates: false)
            }

            // Only intercept content areas: Skip top navigator bar (44pt)
            let screenHeight = window.bounds.height
            let navBarHeight: CGFloat = 44
            let contentRect = CGRect(
                x: 0,
                y: navBarHeight,
                width: window.bounds.width,
                height: screenHeight - navBarHeight
            )

            if let croppedImage = fullImage.cropped(to: contentRect) {
                viewModel.setTabSnapshot(croppedImage, for: tab.id)
            } else {
                viewModel.setTabSnapshot(fullImage, for: tab.id)
            }
        }
    }
}

// MARK: - Overview View (Tab Grid)
struct ChromeTabOverviewView: View {
    @ObservedObject var viewModel: BrowserViewModel
    @ObservedObject var historyVM: HistoryViewModel
    var animation: Namespace.ID

    let onSelectTab: (UUID) -> Void
    let onNewTab: () -> Void
    let onCloseTab: (UUID) -> Void

    @State private var hoveringOverTabId: UUID?
    @State private var showSettings: Bool = false

    private let interItemSpacing: CGFloat = 16
    /// Rows must clear the floating title strip (24pt) plus its 4pt gap above
    /// each card, so the next row's title does not overlap the card above.
    private let lineSpacing: CGFloat = 34
    private let sideInset: CGFloat = 16

    private func calculateNumberOfColumns(availableWidth: CGFloat) -> Int {
        let isLandscape = availableWidth > 600
        let maxColumns = isLandscape ? 4 : 3
        for columns in stride(from: maxColumns, through: 2, by: -1) {
            let cardWidth = (availableWidth - interItemSpacing * CGFloat(columns - 1)) / CGFloat(columns)
            if cardWidth >= 140 {
                return columns
            }
        }
        return 2
    }

    var body: some View {
        VStack(spacing: 0) {
            // Top Navigator Bar
            OverviewNavigationBar(
                viewModel: viewModel,
                onBack: {
                    // From Overview Switch to the currently selected Tab
                    if let currentTabId = viewModel.currentTabId,
                       let tab = viewModel.tabs.first(where: { $0.id == currentTabId }) {
                        viewModel.actriumMode = .focus(tabId: tab.id)
                    } else if let firstTab = viewModel.tabs.first {
                        viewModel.currentTabId = firstTab.id
                        viewModel.actriumMode = .focus(tabId: firstTab.id)
                    }
                },
                openSettings: { showSettings = true }
            )

            // Card Grid
            cardGridView
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .sheet(isPresented: $showSettings) {
            SettingsView(systemType: .settings, viewModel: viewModel)
        }
        .onReceive(NotificationCenter.default.publisher(for: .openTabFromRN)) { notification in
            guard let userInfo = notification.userInfo,
                  let systemAppTypeStr = userInfo[ChromeTabNotificationContract.systemAppType] as? String,
                  let systemTabType = SystemTabType(rawValue: systemAppTypeStr) else { return }
            let additionalProps = userInfo[ChromeTabNotificationContract.additionalProps] as? [String: Any]
            showSettings = true
            withAnimation {
                let _ = viewModel.openSystemTab(
                    systemTabType,
                    additionalProps: additionalProps,
                    replaceAdditionalProps: additionalProps != nil
                )
            }
        }
    }

    private var cardGridView: some View {
        GeometryReader { geometry in
            let availableWidth = geometry.size.width - sideInset * 2
            let columns = calculateNumberOfColumns(availableWidth: availableWidth)
            // Card width ratio corresponds to the device screen, automatically updated when the vertical screen switch
            let cardAspectRatio = max(geometry.size.width, 1) / max(geometry.size.height, 1)

            ScrollViewReader { proxy in
                ScrollView {
                    // Top spacing: Adapt to custom navigation bar
                    Color.clear.frame(height: 15)

                    LazyVGrid(
                        columns: Array(repeating: GridItem(
                            .flexible(minimum: 140),
                            spacing: interItemSpacing
                        ), count: columns),
                        spacing: lineSpacing
                    ) {
                        ForEach(viewModel.tabs) { tab in
                            let isHovering = hoveringOverTabId == tab.id
                            ChromeTabCardView(
                                tab: tab,
                                viewModel: viewModel,
                                onSelect: { onSelectTab(tab.id) },
                                onClose: {
                                    withAnimation(.easeOut(duration: 0.25)) {
                                        onCloseTab(tab.id)
                                    }
                                }
                            )
                            .aspectRatio(cardAspectRatio, contentMode: .fit)
                            .asMatchedTransitionSource(id: tab.id, in: animation)
                            .opacity(isHovering ? 0.5 : 1.0)
                            .transition(.scale(scale: 0.8).combined(with: .opacity))
                            .draggable(tab.id.uuidString) {
                                ChromeTabDragPreviewView(tab: tab)
                            }
                            .dropDestination(for: String.self) { items, _ in
                                guard let sourceIdStr = items.first,
                                      let sourceId = UUID(uuidString: sourceIdStr),
                                      sourceId != tab.id else { return false }
                                withAnimation(.spring(response: 0.35, dampingFraction: 1.0)) {
                                    viewModel.swapSlotPositions(tabId1: sourceId, tabId2: tab.id)
                                    hoveringOverTabId = nil
                                    let tabIds = viewModel.tabsSortedBySlotPosition().map { $0.tab.id.uuidString }
                                    NotificationCenter.default.post(
                                        name: .tabsReorderedFromNative,
                                        object: nil,
                                        userInfo: ["tabIds": tabIds]
                                    )
                                }
                                return true
                            } isTargeted: { targeted in
                                if targeted {
                                    hoveringOverTabId = tab.id
                                } else if hoveringOverTabId == tab.id {
                                    hoveringOverTabId = nil
                                }
                            }
                        }

                        // New Tab Card
                        ChromeNewTabCardView()
                            .aspectRatio(cardAspectRatio, contentMode: .fit)
                            .id("newTabCard")
                            .onTapGesture {
                                onNewTab()
                            }
                    }
                    .padding(.horizontal, sideInset)
                    .padding(.top, 8)
                    .padding(.bottom, 16)
                }
                .onChange(of: viewModel.tabs.count) { oldCount, newCount in
                    if newCount > oldCount {
                        withAnimation {
                            proxy.scrollTo("newTabCard", anchor: .bottom)
                        }
                    }
                }
            }
        }
    }
}

// MARK: - Tab Drag Preview View
struct ChromeTabDragPreviewView: View {
    let tab: Tab
    private let iconWidth: CGFloat = 32

    var body: some View {
        VStack(spacing: 0) {
            ZStack {
                Color(hslString: tab.backgroundColor)
                Image(systemName: "globe")
                    .font(.system(size: 32))
                    .foregroundColor(.white.opacity(0.3))
            }

            HStack(alignment: .center, spacing: 12) {
                ZStack(alignment: .topTrailing) {
                    Circle()
                        .fill(Color(hslString: tab.backgroundColor))
                        .frame(width: iconWidth, height: iconWidth)
                        .overlay {
                            Image(systemName: "plus.viewfinder")
                                .font(.system(size: 14))
                                .foregroundColor(.white.opacity(0.9))
                        }
                }
                .frame(width: iconWidth, height: iconWidth)

                Text(tab.status == .dead ? "\(tab.title)(\(TM.tabStatus.serverClosed()))" : tab.title)
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundColor(Color(hex: "#ECECED"))
                    .lineLimit(1)

                Spacer()
            }
            .frame(height: 56)
            .padding(.horizontal, 14)
            .background(Color(white: 0.9))
        }
        .frame(width: 180, height: 180)
        .clipShape(RoundedRectangle(cornerRadius: 16))
        .shadow(color: .black.opacity(0.5), radius: 10, x: 0, y: 5)
    }
}

// MARK: - Tab Card View (SwiftUI)
struct ChromeTabCardView: View {
    let tab: Tab
    @ObservedObject var viewModel: BrowserViewModel
    let onSelect: () -> Void
    let onClose: () -> Void

    @EnvironmentObject private var theme: ThemeManager

    private func toggleBookmark() {
        let newBookmarkStatus = !tab.isBookmarked
        if let index = viewModel.tabs.firstIndex(where: { $0.id == tab.id }) {
            viewModel.tabs[index].isBookmarked = newBookmarkStatus
            viewModel.scheduleSaveTabs()
        }
        NotificationCenter.default.post(
            name: .tabBookmarkChangedFromNative,
            object: nil,
            userInfo: tab.runtimeBookmarkChangedUserInfo(isBookmarked: newBookmarkStatus)
        )
    }

    private func closeOtherTabs() {
        withAnimation(.spring(response: 0.35, dampingFraction: 0.8)) {
            viewModel.closeOtherTabs(keepTabId: tab.id)
        }
    }

    var body: some View {
        // The macOS overview card: the snapshot fills the whole plate (no
        // embedded footer), with the title floating above the card on its own
        // strip — close glyph, title, nothing else.
        ZStack {
            Color(hslString: tab.backgroundColor)

            if let snapshot = viewModel.tabSnapshots[tab.id] {
                GeometryReader { geo in
                    Image(uiImage: snapshot)
                        .resizable()
                        .aspectRatio(contentMode: .fill)
                        .frame(width: geo.size.width, height: geo.size.height)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .clipShape(RoundedRectangle(cornerRadius: ShellTheme.cardCornerRadius, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: ShellTheme.cardCornerRadius, style: .continuous)
                .strokeBorder(ShellTheme.separator.dynamic, lineWidth: ShellTheme.cardBorderWidth)
        }
        .shadow(
            color: .black.opacity(ShellTheme.cardShadowOpacity),
            radius: ShellTheme.cardShadowRadius,
            x: ShellTheme.cardShadowOffset.width,
            y: ShellTheme.cardShadowOffset.height
        )
        .contentShape(Rectangle())
        .onTapGesture { onSelect() }
        .overlay(alignment: .top) {
            floatingTitleBar
                .frame(height: ShellTheme.cardTitleBarHeight)
                .offset(y: -(ShellTheme.cardTitleBarHeight + ShellTheme.cardTitleBarGap))
        }
        .onAppear {
            // Memory Warning Recovered Snapshots When Cards appear, load from disk as necessary
            viewModel.loadSnapshotIfNeeded(for: tab.id)
        }
        .contextMenu {
            if tab.title != TM.active.blackTab() {
                Button {
                    toggleBookmark()
                } label: {
                    Label(tab.isBookmarked ? TM.tabContextMenu.unbookmark() : TM.tabContextMenu.bookmark(),
                          systemImage: tab.isBookmarked ? "star.slash" : "star")
                }
            }

            Button(role: .destructive) {
                onClose()
            } label: {
                Label(TM.tabContextMenu.closeTab(), systemImage: "xmark")
            }

            if viewModel.tabs.count > 1 {
                Divider()
                Button(role: .destructive) {
                    closeOtherTabs()
                } label: {
                    Label(TM.tabContextMenu.closeOtherTabs(), systemImage: "xmark")
                }
            }
        }
    }

    /// The macOS floating title strip: small close glyph plus a 12pt title,
    /// sitting above the card with its own hit-testing area.
    private var floatingTitleBar: some View {
        HStack(spacing: ShellTheme.cardTitleBarItemSpacing) {
            Button(action: onClose) {
                Image(systemName: "xmark.circle.fill")
                    .font(.system(size: ShellTheme.cardCloseIconFontSize))
                    .foregroundStyle(
                        ShellTheme.secondaryLabel.dynamic.opacity(ShellTheme.cardCloseIconOpacity)
                    )
                    .frame(
                        width: ShellTheme.cardCloseButtonSize,
                        height: ShellTheme.cardCloseButtonSize
                    )
            }
            .buttonStyle(.plain)
            .contentShape(Rectangle())

            Text(cardTitle)
                .font(.system(size: ShellTheme.cardTitleFontSize, weight: .medium))
                .foregroundStyle(ShellTheme.label.dynamic.opacity(ShellTheme.cardTitleOpacity))
                .lineLimit(1)
                .truncationMode(.tail)

            Spacer(minLength: 0)
        }
        .padding(.horizontal, ShellTheme.cardTitleBarHorizontalPadding)
    }

    private var cardTitle: String {
        let base = tab.title.isEmpty ? ShellTheme.cardTitlePlaceholder : tab.title
        return tab.status == .dead ? "\(base)(\(TM.tabStatus.serverClosed()))" : base
    }
}

// MARK: - New Tab Card (SwiftUI)
struct ChromeNewTabCardView: View {
    var body: some View {
        // The macOS NewTabPanel: the white card plate with one centred plus
        // glyph sized off the card's own width, plus the shared border and
        // shadow treatment.
        GeometryReader { geo in
            ZStack {
                RoundedRectangle(cornerRadius: ShellTheme.cardCornerRadius, style: .continuous)
                    .fill(ShellTheme.overviewCard.dynamic)

                Image(systemName: "plus")
                    .font(.system(
                        size: min(geo.size.width, geo.size.height) * 0.16
                    ))
                    .foregroundStyle(ShellTheme.secondaryLabel.dynamic)
            }
        }
        .overlay {
            RoundedRectangle(cornerRadius: ShellTheme.cardCornerRadius, style: .continuous)
                .strokeBorder(ShellTheme.separator.dynamic, lineWidth: ShellTheme.cardBorderWidth)
        }
        .shadow(
            color: .black.opacity(ShellTheme.cardShadowOpacity),
            radius: ShellTheme.cardShadowRadius,
            x: ShellTheme.cardShadowOffset.width,
            y: ShellTheme.cardShadowOffset.height
        )
    }
}

// MARK: - Focus View (Single Tab)
struct ChromeTabFocusView: View {
    let initialTabId: UUID
    @ObservedObject var viewModel: BrowserViewModel
    @ObservedObject var historyVM: HistoryViewModel
    let onBackToOverview: () -> Void

    @State private var hoveredTabId: UUID?
    @State private var viewWidth: CGFloat = 390
    /// Coalesces the post-resize re-capture.
    @State private var snapshotResizeTask: Task<Void, Never>?
    /// Favorites shown on the start page; loaded on the page's appear so the
    /// body itself never reads the database.
    @State private var startPageBookmarks: [AppleBrowserBookmarkItem] = []
    /// Whole chrome bar height, matching the macOS toolbar (45).
    private let tabHeight: CGFloat = ShellTheme.toolbarHeight
    private let maxTabWidth: CGFloat = 240
    private let minTabWidth: CGFloat = 120

    /// Current Displayed tab(Following) viewModel.currentTabId Change, achieved sheet Inner Switch tab)
    private var currentTab: Tab? {
        if let tabId = viewModel.currentTabId {
            return viewModel.tabs.first(where: { $0.id == tabId })
        }
        return viewModel.tabs.first(where: { $0.id == initialTabId })
    }

    /// Per-Tab widths, the macOS rule: the active Tab is the wide one at its
    /// fixed width; inactive Tabs size to their titles between the floors.
    /// When the whole strip overflows, inactive Tabs compress first (to their
    /// compressed floor), then the active Tab gives up its extra, then every
    /// Tab shares the remaining shortfall — the macOS adaptive ladder.
    private func tabWidths() -> [CGFloat] {
        let active = viewModel.currentTabId
        let titleFont = UIFont.systemFont(ofSize: 12.5)
        var widths = viewModel.tabs.map { tab -> CGFloat in
            if tab.id == active { return ShellTheme.activeTabWidth }
            let title = tab.title.isEmpty ? "New Tab" : tab.title
            let titleWidth = ceil((title as NSString).size(withAttributes: [.font: titleFont]).width)
            return min(
                ShellTheme.inactiveTabMaxWidth,
                max(ShellTheme.inactiveTabMinWidth, titleWidth + ShellTheme.inactiveTabTitlePadding)
            )
        }
        let count = widths.count
        guard count > 0 else { return widths }

        let stripWidth = viewWidth - 44 - 44 - tabHeight
        let budget = { (activeWidth: CGFloat) -> CGFloat in
            var total = activeWidth
            for (tab, width) in zip(viewModel.tabs, widths) where tab.id != active {
                total += width
            }
            return total + CGFloat(count - 1) * ShellTheme.tabSeparation - stripWidth
        }

        // Ladder 1: inactive Tabs give up their title-driven extra, down to
        // their compressed floor.
        let over = budget(ShellTheme.activeTabWidth)
        if over > 0 {
            let inactiveIndices = viewModel.tabs.indices.filter { viewModel.tabs[$0].id != active }
            let currentInactive = inactiveIndices.reduce(into: 0) { $0 += widths[$1] }
            let target = max(
                CGFloat(inactiveIndices.count) * ShellTheme.inactiveTabCompressedFloor,
                currentInactive - over
            )
            if currentInactive > 0, target < currentInactive {
                let scale = target / currentInactive
                for index in inactiveIndices {
                    widths[index] = max(
                        ShellTheme.inactiveTabCompressedFloor,
                        floor(widths[index] * scale)
                    )
                }
            }
        }

        // Ladder 2: the active Tab gives up its extra down to its compressed
        // floor.
        if let activeIndex = viewModel.tabs.firstIndex(where: { $0.id == active }) {
            let stillOver = budget(widths[activeIndex])
            if stillOver > 0 {
                widths[activeIndex] = max(
                    ShellTheme.activeTabCompressedFloor,
                    widths[activeIndex] - stillOver
                )
            }
        }

        // Ladder 3: every Tab shares any remaining shortfall equally.
        let total = widths.reduce(0, +) + CGFloat(count - 1) * ShellTheme.tabSeparation
        if total > stripWidth, total > 0 {
            let scale = max(0, (stripWidth - CGFloat(count - 1) * ShellTheme.tabSeparation)) / (total - CGFloat(count - 1) * ShellTheme.tabSeparation)
            for index in widths.indices {
                widths[index] = max(24, floor(widths[index] * scale))
            }
        }
        return widths
    }

    var body: some View {
        VStack(spacing: 0) {
            // Top Navigator Bar
            FocusModeNavigationBar(
                viewModel: viewModel,
                hoveredTabId: $hoveredTabId,
                tabHeight: tabHeight,
                tabWidths: tabWidths(),
                availableWidth: viewWidth,
                onBackToOverview: onBackToOverview
            )

            // Content Area
            GeometryReader { geometry in
                if let tab = currentTab {
                    // A fresh tab with no address yet renders the start page
                    // (Favorites / History switcher over the tile grid) instead
                    // of the blank RN shell, mirroring the macOS and phone
                    // shells.
                    if tab.isPhoneStartPage {
                        PhoneStartPageView(
                            bookmarks: startPageBookmarks,
                            historyItems: historyVM.recentItems,
                            onOpen: { url in
                                viewModel.submitAddress(url.absoluteString)
                            }
                        )
                        .frame(width: geometry.size.width, height: geometry.size.height)
                        .id(tab.id)
                        .onAppear {
                            viewWidth = geometry.size.width
                            startPageBookmarks = BrowserDataRepository.shared.loadBookmarks(limit: 24)
                            historyVM.loadRecent(limit: 24)
                        }
                    } else {
                    SingleTabRootView(
                        tab: tab,
                        viewModel: viewModel,
                        historyVM: historyVM,
                        containerSize: CGSize(
                            width: max(geometry.size.width, 1),
                            height: max(geometry.size.height, 1)
                        )
                    )
                    .frame(width: geometry.size.width, height: geometry.size.height)
                    .id(tab.id)
                    .onAppear {
                        viewWidth = geometry.size.width
                        // Tab Enter full screen view, notify RN Clear Unread Status side
                        NotificationCenter.default.post(
                            name: .tabEnteredFullscreenFromNative,
                            object: nil,
                            userInfo: tab.runtimeFullscreenEnteredUserInfo
                        )
                        // macOS rule: a tab entering focus with no cached
                        // snapshot schedules one coalesced capture; tabs that
                        // already have one never pay for a re-render.
                        if viewModel.tabSnapshots[tab.id] == nil {
                            Task { @MainActor in
                                try? await Task.sleep(nanoseconds: 300_000_000)
                                guard currentTab?.id == tab.id,
                                      viewModel.tabSnapshots[tab.id] == nil else { return }
                                viewModel.captureTabSnapshot(for: tab.id)
                            }
                        }
                    }
                    .onDisappear {
                        // Tab Exit fullscreen view
                        NotificationCenter.default.post(
                            name: .tabExitedFullscreenFromNative,
                            object: nil,
                            userInfo: tab.runtimeFullscreenExitedUserInfo
                        )
                    }
                    .onChange(of: geometry.size.width) { _, newWidth in
                        viewWidth = newWidth
                        // macOS rule: after geometry settles (rotation,
                        // Split View), the visible tab re-captures so the
                        // snapshot matches the new page geometry.
                        snapshotResizeTask?.cancel()
                        snapshotResizeTask = Task { @MainActor in
                            try? await Task.sleep(nanoseconds: 300_000_000)
                            guard !Task.isCancelled, let focused = currentTab else { return }
                            viewModel.captureTabSnapshot(for: focused.id)
                        }
                    }
                    .onChange(of: tab.id) { oldTabId, newTabId in
                        // Focus Mode-down Switch tab , you can quit the old one first. tab♪ And then new ♪ tab
                        NotificationCenter.default.post(
                            name: .tabExitedFullscreenFromNative,
                            object: nil,
                            userInfo: Tab.runtimeFullscreenUserInfo(tabId: oldTabId.uuidString)
                        )
                        NotificationCenter.default.post(
                            name: .tabEnteredFullscreenFromNative,
                            object: nil,
                            userInfo: Tab.runtimeFullscreenUserInfo(
                                tabId: newTabId.uuidString,
                                title: tab.title
                            )
                        )
                    }
                    }
                }
            }
        }
    }
}
