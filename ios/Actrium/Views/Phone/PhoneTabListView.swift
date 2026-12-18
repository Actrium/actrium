import SwiftUI
import Kingfisher
import ActriumCore

/// Safari-style tab switcher — the "edit view" of the shell.
///
/// Layout follows the iOS Safari tab switcher: circular search and overflow
/// controls on top, a grid of page cards (each with a close badge and its title
/// underneath), and a bottom row of new-tab, an Active/Bookmarks segment and a
/// done button.
struct PhoneTabListView: View {
    enum Segment: Hashable {
        /// The open pages grid.
        case recentlyVisited
        /// Bookmarked pages.
        case favorites
    }

    @ObservedObject var viewModel: BrowserViewModel
    @ObservedObject var historyVM: HistoryViewModel
    var animation: Namespace.ID
    var onSelect: (Tab) -> Void
    var onDone: () -> Void

    @State private var segment: Segment = .recentlyVisited
    /// The tab group the grid is filtered to; nil is the default "Tabs"
    /// entry, which shows every open tab.
    @State private var selectedGroupId: UUID?
    /// The new-group alert's draft name.
    @State private var isNewGroupAlertPresented = false
    @State private var groupNameDraft = ""
    @State private var isTabGroupManagerPresented = false
    @State private var isSearchActive = false
    @State private var searchText = ""
    @State private var isScrubbingGroups = false
    @State private var groupBarWidth: CGFloat = 1
    @FocusState private var isSearchFieldFocused: Bool
    @Namespace private var segmentNamespace

    private let columns = [
        GridItem(.flexible(), spacing: 18),
        GridItem(.flexible(), spacing: 18)
    ]

    private let controlSize: CGFloat = 54

    /// Bookmarks are URL-keyed and live independently of open tabs, so a
    /// favorite stays in this list after its tab is closed.
    private var bookmarks: [AppleBrowserBookmarkItem] {
        viewModel.bookmarks
    }

    private var visibleTabs: [Tab] {
        let tabs = PhoneTabListFilter.tabs(
            viewModel.tabs,
            query: searchText,
            displayTitle: viewModel.displayTitle(for:)
        )
        guard let selectedGroupId else { return tabs }
        return tabs.filter { $0.groupId == selectedGroupId }
    }

    private var visibleBookmarks: [AppleBrowserBookmarkItem] {
        PhoneTabListFilter.bookmarks(bookmarks, query: searchText)
    }

    var body: some View {
        ZStack {
            ActriumTheme.workspaceBackground.ignoresSafeArea()

            VStack(spacing: 0) {
                topBar

                activeGrid
                    .frame(maxWidth: .infinity, maxHeight: .infinity)

                bottomBar
            }
        }
        .background(ActriumTheme.workspaceBackground)
        .alert("New Tab Group", isPresented: $isNewGroupAlertPresented) {
            TextField("Group name", text: $groupNameDraft)
            Button("Cancel", role: .cancel) {}
            Button("Create") {
                let name = groupNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                let group = viewModel.createGroup(name: name)
                selectedGroupId = group.id
            }
        }
        .sheet(isPresented: $isTabGroupManagerPresented) {
            PhoneTabGroupManagerSheet(
                viewModel: viewModel,
                selectedGroupId: $selectedGroupId
            )
            .presentationDetents([.medium, .large])
            .presentationDragIndicator(.hidden)
        }
    }

    // MARK: - Top bar

    private var topBar: some View {
        HStack(spacing: 12) {
            if isSearchActive {
                searchField
                    .frame(maxWidth: .infinity)

                Button("Cancel", action: dismissSearch)
                    .font(.system(size: 16))
                    .foregroundStyle(ActriumTheme.label)
            } else {
                circleControl("magnifyingglass", accessibility: TM.active.search(), action: openSearch)

                Spacer()

                Menu {
                    Button {
                        isTabGroupManagerPresented = true
                    } label: {
                        Label("Manage Tab Groups", systemImage: "square.on.square")
                    }

                    Divider()

                    Button {
                        copyAllTabURLs()
                    } label: {
                        Label("Copy All URLs", systemImage: "doc.on.doc")
                    }
                    Button {
                        bookmarkAllTabs()
                    } label: {
                        Label("Bookmark All Tabs", systemImage: "star")
                    }

                    Divider()

                    Button {
                        openSystemSettings()
                    } label: {
                        Label(SystemTabType.settings.title, systemImage: SystemTabType.settings.icon)
                    }
                } label: {
                    circleControlLabel("ellipsis")
                }
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 12)
    }

    private var searchField: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 16))
                .foregroundStyle(ActriumTheme.secondaryLabel)

            TextField("Search", text: $searchText)
                .textFieldStyle(.plain)
                .font(.system(size: 16))
                .foregroundStyle(ActriumTheme.label)
                .focused($isSearchFieldFocused)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
                .submitLabel(.search)
                .accessibilityLabel("Search")

            if !searchText.isEmpty {
                Button {
                    searchText = ""
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 16))
                        .foregroundStyle(ActriumTheme.secondaryLabel)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear Search")
            }
        }
        .padding(.horizontal, 14)
        .frame(height: controlSize)
        .background(Capsule().fill(Color.primary.opacity(0.06)))
        .overlay {
            Capsule()
                .strokeBorder(Color.accentColor.opacity(0.75), lineWidth: 2)
                .opacity(isSearchFieldFocused ? 1 : 0)
                .animation(.easeOut(duration: 0.12), value: isSearchFieldFocused)
        }
    }

    // MARK: - Active grid

    private var activeGrid: some View {
        ScrollViewReader { proxy in
            ScrollView {
                if viewModel.tabs.isEmpty {
                    emptyState
                } else if visibleTabs.isEmpty {
                    noResultsState
                } else {
                    LazyVGrid(columns: columns, spacing: 22) {
                        ForEach(visibleTabs) { tab in
                            PhoneTabCardView(
                                tab: tab,
                                viewModel: viewModel,
                                historyVM: historyVM,
                                animation: animation,
                                onSelect: {
                                    dismissSearch()
                                    withAnimation(.easeInOut(duration: 0.2)) {
                                        viewModel.currentTabId = tab.id
                                    }
                                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) {
                                        onSelect(tab)
                                    }
                                },
                                onClose: {
                                    withAnimation(.spring(response: 0.35, dampingFraction: 0.8)) {
                                        viewModel.closeTab(id: tab.id)
                                    }
                                }
                            )
                            .id(tab.id)
                        }
                    }
                    .padding(.horizontal, 20)
                    Color.clear.frame(height: 24).id("bottomSpacer")
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: viewModel.tabs.count) { oldCount, newCount in
                if newCount > oldCount {
                    withAnimation {
                        proxy.scrollTo("bottomSpacer", anchor: .bottom)
                    }
                }
            }
        }
    }

    // MARK: - Bookmarks

    private var bookmarksList: some View {
        ScrollView {
            if bookmarks.isEmpty {
                emptyState
            } else if visibleBookmarks.isEmpty {
                noResultsState
            } else {
                LazyVStack(spacing: 0) {
                    ForEach(visibleBookmarks, id: \.id) { bookmark in
                        BookmarkRow(
                            bookmark: bookmark,
                            onOpen: {
                                guard let tab = viewModel.openBookmark(bookmark) else { return }
                                dismissSearch()
                                onSelect(tab)
                            }
                        )
                        Divider()
                            .overlay(ActriumTheme.separator)
                            .padding(.leading, 64)
                    }
                }
                .padding(.horizontal, 20)
            }
        }
        .scrollDismissesKeyboard(.interactively)
    }

    // MARK: - Bottom bar

    private var allGroupEntries: [(id: UUID?, title: String)] {
        var entries: [(id: UUID?, title: String)] = [(nil, "No Tab Group")]
        for group in viewModel.tabGroups {
            entries.append((group.id, group.name.isEmpty ? "Tab Group" : group.name))
        }
        return entries
    }

    private var displayedGroupEntries: [(id: UUID?, title: String)] {
        let all = allGroupEntries
        if isScrubbingGroups || all.count <= 2 {
            return all
        }
        let second = all.first(where: { $0.id == selectedGroupId && $0.id != nil }) ?? all[1]
        return [all[0], second]
    }

    private var bottomBar: some View {
        HStack(spacing: 8) {
            if !isScrubbingGroups {
                circleControl("plus", accessibility: "New Tab", action: addTab)
                    .transition(.scale.combined(with: .opacity))
            }

            groupSwitcher
                .frame(maxWidth: .infinity)

            if !isScrubbingGroups {
                Button(action: onDone) {
                    Image(systemName: "checkmark")
                        .font(.system(size: 20, weight: .semibold))
                        .foregroundStyle(.white)
                        .frame(width: controlSize, height: controlSize)
                        .background(Circle().fill(Color.accentColor))
                }
                .accessibilityLabel("Done")
                .transition(.scale.combined(with: .opacity))
            }
        }
        .animation(.spring(response: 0.28, dampingFraction: 0.85), value: isScrubbingGroups)
        .padding(.horizontal, 20)
        .padding(.top, 10)
        .padding(.bottom, 6)
    }

    /// Tab-group switcher:
    /// - 1 group: "No Tab Group" fills the full switcher width.
    /// - 2+ groups: shows 2 pills by default ("No Tab Group" always first).
    /// - Long-press: hides side buttons, expands to full width showing all
    ///   groups, and lets the user scrub horizontally to switch groups.
    private var groupSwitcher: some View {
        let entries = displayedGroupEntries
        let scrubGesture = LongPressGesture(minimumDuration: 0.25)
            .sequenced(before: DragGesture(minimumDistance: 0, coordinateSpace: .named("groupSwitcherBar")))
            .onChanged { value in
                switch value {
                case .second(true, nil):
                    if !isScrubbingGroups {
                        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
                        withAnimation(.spring(response: 0.28, dampingFraction: 0.85)) {
                            isScrubbingGroups = true
                        }
                    }
                case .second(true, let drag?):
                    if !isScrubbingGroups {
                        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
                        withAnimation(.spring(response: 0.28, dampingFraction: 0.85)) {
                            isScrubbingGroups = true
                        }
                    }
                    let all = allGroupEntries
                    guard !all.isEmpty, groupBarWidth > 0 else { return }
                    let ratio = min(max(drag.location.x / groupBarWidth, 0), 0.9999)
                    let idx = Int(ratio * CGFloat(all.count))
                    let targetId = all[idx].id
                    if selectedGroupId != targetId {
                        UISelectionFeedbackGenerator().selectionChanged()
                        withAnimation(.snappy(duration: 0.16)) {
                            selectedGroupId = targetId
                        }
                    }
                default:
                    break
                }
            }
            .onEnded { _ in
                withAnimation(.spring(response: 0.28, dampingFraction: 0.85)) {
                    isScrubbingGroups = false
                }
            }

        return HStack(spacing: 4) {
            ForEach(Array(entries.enumerated()), id: \.offset) { _, entry in
                groupOption(id: entry.id, title: entry.title)
            }
        }
        .padding(3)
        .frame(maxWidth: .infinity)
        .background(
            GeometryReader { geo in
                Capsule()
                    .fill(Color.primary.opacity(0.06))
                    .onAppear { groupBarWidth = geo.size.width }
                    .onChange(of: geo.size.width) { _, newWidth in
                        groupBarWidth = newWidth
                    }
            }
        )
        .coordinateSpace(name: "groupSwitcherBar")
        .simultaneousGesture(scrubGesture)
    }

    private func groupOption(id: UUID?, title: String) -> some View {
        let isSelected = selectedGroupId == id
        return Button {
            guard !isScrubbingGroups else { return }
            withAnimation(.snappy(duration: 0.22)) {
                selectedGroupId = id
            }
        } label: {
            Text(title)
                .font(.system(size: 15, weight: isSelected ? .semibold : .regular))
                .foregroundStyle(isSelected ? ActriumTheme.label : ActriumTheme.secondaryLabel)
                .lineLimit(1)
                .minimumScaleFactor(0.75)
                .padding(.horizontal, 10)
                .frame(maxWidth: .infinity)
                .frame(height: controlSize - 6)
                .background {
                    if isSelected {
                        Capsule().fill(ActriumTheme.activeTabPlate)
                    }
                }
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
    }

    // MARK: - Shared pieces

    private var emptyState: some View {
        VStack(spacing: 43) {
            Image("active_black")
                .resizable()
                .aspectRatio(contentMode: .fit)
                .frame(height: 52)

            Text("\(TM.emptyActive.title())\n\(TM.emptyActive.subtitle())")
                .font(.system(size: 20))
                .foregroundColor(Color(hex: "#565656"))
                .multilineTextAlignment(.center)
                .lineSpacing(3)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 80)
    }

    private var noResultsState: some View {
        VStack(spacing: 43) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 44, weight: .light))
                .foregroundStyle(ActriumTheme.secondaryLabel)

            Text("No Results")
                .font(.system(size: 20))
                .foregroundColor(Color(hex: "#565656"))
                .multilineTextAlignment(.center)
                .lineSpacing(3)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 80)
    }

    private func circleControl(
        _ symbol: String,
        accessibility: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            circleControlLabel(symbol)
        }
        .accessibilityLabel(accessibility)
    }

    private func circleControlLabel(_ symbol: String) -> some View {
        Image(systemName: symbol)
            .font(.system(size: 20, weight: .medium))
            .foregroundStyle(ActriumTheme.label)
            .frame(width: controlSize, height: controlSize)
            .asGlassEffect(in: Circle(), interactive: true)
    }

    // MARK: - Actions

    private func addTab() {
        let newTab = viewModel.addNewTab()
        viewModel.switchToTab(id: newTab.id)
        // A new phone tab starts on the Favorites (Bookmarks) page, with the
        // Favorites / History switcher above it.
        viewModel.submitAddress("about:bookmarks")
        onDone()
    }

    private func openSearch() {
        withAnimation(.snappy(duration: 0.22)) {
            isSearchActive = true
        }
        isSearchFieldFocused = true
    }

    private func dismissSearch() {
        isSearchFieldFocused = false
        withAnimation(.snappy(duration: 0.22)) {
            searchText = ""
            isSearchActive = false
        }
    }

    /// Copies every Tab's address, one per line.
    private func copyAllTabURLs() {
        let urls = viewModel.tabs.compactMap { $0.url?.absoluteString }
        guard !urls.isEmpty else { return }
        UIPasteboard.general.string = urls.joined(separator: "\n")
    }

    /// Bookmarks every Tab that can be bookmarked. A tab whose canonical
    /// address is already bookmarked is skipped, so the bulk action never
    /// rewrites an existing bookmark's title or other metadata.
    private func bookmarkAllTabs() {
        var bookmarked = BrowserDataRepository.shared.bookmarkedCanonicalAddresses()
        for tab in viewModel.tabs where tab.supportsBookmark {
            guard let url = tab.url,
                  let canonical = BrowserDataRepository.canonicalAddress(url),
                  !bookmarked.contains(canonical) else { continue }
            _ = BrowserDataRepository.shared.setBookmark(
                title: tab.title,
                address: url.absoluteString,
                favicon: nil,
                bookmarked: true
            )
            bookmarked.insert(canonical)
        }
        viewModel.refreshBookmarks()
    }

    /// Settings jumps straight to this app's page in the system Settings app
    /// instead of opening the in-app Settings document.
    private func openSystemSettings() {
        onDone()
        guard let settingsURL = URL(string: UIApplication.openSettingsURLString) else { return }
        UIApplication.shared.open(settingsURL)
    }

    private func closeAllTabs() {
        withAnimation(.spring(response: 0.35, dampingFraction: 0.8)) {
            for tab in viewModel.tabs where tab.id != viewModel.currentTabId {
                viewModel.closeTab(id: tab.id)
            }
        }
    }
}

// MARK: - Card

/// One page card: the snapshot with a close badge on its corner, and the page
/// identity underneath — the arrangement the iOS tab switcher uses.
struct PhoneTabCardView: View {
    let tab: Tab
    @ObservedObject var viewModel: BrowserViewModel
    var historyVM: HistoryViewModel
    var animation: Namespace.ID
    let onSelect: () -> Void
    let onClose: () -> Void

    /// Name shown under the card. Blank tabs are named by the shell in English;
    /// see `BrowserViewModel.displayTitle(for:)`.
    private var displayTitle: String {
        viewModel.displayTitle(for: tab)
    }

    /// Width / height of a card: the screen's own proportions, shortened a
    /// little so the grid reads as cards rather than full-height page columns.
    /// Raise the factor for shorter cards.
    private static var cardAspectRatio: CGFloat {
        let bounds = UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .first?.screen.bounds
        guard let bounds, bounds.height > 0 else { return 0.55 }
        return (bounds.width / bounds.height) * 1.2
    }

    private func toggleBookmark() {
        viewModel.toggleBookmark(for: tab.id)
    }

    private func openInNewTab() {
        guard let url = tab.url else { return }
        viewModel.openHistoryEntry(url, inNewTab: true)
    }

    private func duplicateTab() {
        viewModel.duplicateTab(tab)
    }

    private func closeOtherTabs() {
        withAnimation(.spring(response: 0.35, dampingFraction: 0.8)) {
            viewModel.closeOtherTabs(keepTabId: tab.id)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ZStack(alignment: .topTrailing) {
                preview

                Button(action: onClose) {
                    Image(systemName: "xmark")
                        .font(.system(size: 12, weight: .bold))
                        .foregroundStyle(Color(hex: "#8E8E93"))
                        .frame(width: 26, height: 26)
                        .background(Circle().fill(Color.white))
                        .shadow(color: Color.black.opacity(0.18), radius: 2, y: 1)
                }
                // Sits inside the card's own top-right corner.
                .padding(8)
                .accessibilityLabel(TM.tabContextMenu.closeTab())
            }

            titleRow
        }
        .asMatchedTransitionSource(id: tab.id, in: animation)
        .onAppear {
            // Memory warning recovery: cards reload snapshots from disk as needed.
            viewModel.loadSnapshotIfNeeded(for: tab.id)
        }
        .contextMenu {
            if tab.supportsBookmark {
                Button {
                    toggleBookmark()
                } label: {
                    Label(
                        tab.isBookmarked ? TM.tabContextMenu.unbookmark() : TM.tabContextMenu.bookmark(),
                        systemImage: tab.isBookmarked ? "star.slash" : "star"
                    )
                }
                Divider()
            }

            Button {
                if let url = tab.url {
                    UIPasteboard.general.string = url.absoluteString
                }
            } label: {
                Label("Copy URL", systemImage: "doc.on.doc")
            }
            .disabled(tab.url == nil)

            Button {
                openInNewTab()
            } label: {
                Label("Open in New Tab", systemImage: "plus.square.on.square")
            }
            .disabled(tab.url == nil)

            Button {
                duplicateTab()
            } label: {
                Label("Copy Tab", systemImage: "square.on.square")
            }
            .disabled(tab.url == nil)

            Button(role: .destructive) {
                onClose()
            } label: {
                Label(TM.tabContextMenu.closeTab(), systemImage: "xmark")
            }

            Divider()

            Button {
                let group = viewModel.createGroup(name: "")
                viewModel.addTabToGroup(tabId: tab.id, groupId: group.id)
            } label: {
                Label("Add to New Tab Group", systemImage: "folder.badge.plus")
            }

            ForEach(viewModel.tabGroups.filter { $0.id != tab.groupId }) { group in
                Button {
                    viewModel.addTabToGroup(tabId: tab.id, groupId: group.id)
                } label: {
                    Label(
                        "Add to \(group.name.isEmpty ? "Tab Group" : group.name)",
                        systemImage: "folder"
                    )
                }
            }
        }
    }

    private var preview: some View {
        // `Color.clear` is the sizing base: it accepts whatever the grid cell
        // proposes, so the snapshot (an overlay) can never widen the cell and
        // collapse the two-column grid into one.
        Color.clear
            .aspectRatio(Self.cardAspectRatio, contentMode: .fit)
            .overlay {
                Group {
                    if let snapshot = viewModel.tabSnapshots[tab.id] {
                        Image(uiImage: snapshot)
                            .resizable()
                            .scaledToFill()
                    } else {
                        ActriumTheme.tabContentBackground
                    }
                }
                // Display-only content: the card itself owns the tap target,
                // so the snapshot never steals or blocks it.
                .allowsHitTesting(false)
            }
            .clipShape(RoundedRectangle(cornerRadius: 12))
            // macOS card treatment: a soft shadow, no stroke.
            .shadow(
                color: Color.black.opacity(ActriumTheme.Metrics.cardShadowOpacity),
                radius: ActriumTheme.Metrics.cardShadowRadius,
                x: ActriumTheme.Metrics.cardShadowOffset.width,
                y: ActriumTheme.Metrics.cardShadowOffset.height
            )
            .contentShape(RoundedRectangle(cornerRadius: 12))
            .onTapGesture(perform: onSelect)
    }

    private var titleRow: some View {
        HStack(spacing: 6) {
            identityIcon

            Text(tab.status == .dead ? "\(displayTitle)(\(TM.tabStatus.serverClosed()))" : displayTitle)
                .font(.system(size: 15))
                .foregroundStyle(ActriumTheme.label)
                .lineLimit(1)

            Spacer(minLength: 0)
        }
        .contentShape(Rectangle())
        .onTapGesture(perform: onSelect)
    }

    private var identityIcon: some View {
        ZStack(alignment: .topTrailing) {
            Group {
                if tab.status == .dead {
                    Image("service_stop")
                } else if let icon = tab.icon, let url = URL(string: icon) {
                    KFImage(url)
                        .resizable()
                        .scaledToFit()
                } else {
                    RoundedRectangle(cornerRadius: 3)
                        .fill(Color(hslString: tab.backgroundColor))
                        .overlay(
                            Image(systemName: "globe")
                                .font(.system(size: 10))
                                .foregroundStyle(.white.opacity(0.9))
                        )
                }
            }
            .frame(width: 16, height: 16)

            if tab.hasUnreadMessage {
                Circle()
                    .fill(Color.red)
                    .frame(width: 7, height: 7)
                    .offset(x: 2, y: -2)
            }
        }
        .frame(width: 16, height: 16)
    }
}

// MARK: - Bookmark row

private struct BookmarkRow: View {
    let bookmark: AppleBrowserBookmarkItem
    let onOpen: () -> Void

    var body: some View {
        Button(action: onOpen) {
            HStack(spacing: 12) {
                ZStack(alignment: .topTrailing) {
                    if let icon = bookmark.favicon, let url = URL(string: icon) {
                        KFImage(url)
                            .resizable()
                            .scaledToFit()
                            .frame(width: 32, height: 32)
                            .clipShape(RoundedRectangle(cornerRadius: 7))
                    } else {
                        RoundedRectangle(cornerRadius: 7)
                            .fill(ActriumTheme.tabContentBackground)
                            .frame(width: 32, height: 32)
                            .overlay(
                                Image(systemName: "globe")
                                    .font(.system(size: 14))
                                    .foregroundStyle(ActriumTheme.secondaryLabel)
                            )
                    }
                }
                .frame(width: 32, height: 32)

                VStack(alignment: .leading, spacing: 2) {
                    Text(bookmark.title)
                        .font(.system(size: 16))
                        .foregroundStyle(ActriumTheme.label)
                        .lineLimit(1)

                    Text(bookmark.address)
                        .font(.system(size: 12))
                        .foregroundStyle(ActriumTheme.secondaryLabel)
                        .lineLimit(1)
                }

                Spacer(minLength: 0)
            }
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}
struct PhoneBrowserView: View {
    let tab: Tab
    @ObservedObject var viewModel: BrowserViewModel
    var historyVM: HistoryViewModel
    /// Set for the tab-backed Library pages. The host already positions the
    /// page below the Favorites/History switcher and above the floating
    /// toolbar, so the runtime must not add its own safe-area padding.
    var hostInsetsContent: Bool = false

    private var pageSafeAreaInsets: RuntimeSafeAreaInsets {
        let windowInsets = UIApplication.shared.keyWindowSafeAreaInsets
        return RuntimeSafeAreaInsets(
            top: hostInsetsContent ? 0 : windowInsets.top,
            right: windowInsets.right,
            bottom: hostInsetsContent
                ? 0
                : windowInsets.bottom
                    + ActriumTheme.Metrics.iosControlHeight
                    + ActriumTheme.Metrics.iosControlBottomPadding,
            left: windowInsets.left
        )
    }

    var body: some View {
        GeometryReader { geometry in
            SingleTabRootView(
                tab: tab,
                viewModel: viewModel,
                historyVM: historyVM,
                containerSize: geometry.size,
                safeAreaInsets: pageSafeAreaInsets
            )
            .id(tab.id)
            .onAppear {
                // Tab Enter Full Screen View
                NotificationCenter.default.post(
                    name: .tabEnteredFullscreenFromNative,
                    object: nil,
                    userInfo: tab.runtimeFullscreenEnteredUserInfo
                )
            }
            .onDisappear {
                // Tab Exit fullscreen view
                NotificationCenter.default.post(
                    name: .tabExitedFullscreenFromNative,
                    object: nil,
                    userInfo: tab.runtimeFullscreenExitedUserInfo
                )
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            // The Library pages are host-inset and their runtime content can
            // leave a strip below the list; paint it with the workspace colour
            // instead of the window's black. Web and Guest pages keep the
            // black letterbox.
            .background(hostInsetsContent ? ActriumTheme.workspaceBackground : Color.black)
            .background(
                SheetWillDismissObserver(tabId: tab.id, viewModel: viewModel)
            )
        }
    }
}

// MARK: - Sheet The transects when the gestures are closed.

/// Pass. UIAdaptivePresentationControllerDelegate Yes. sheet Start of sign-off (willDismiss)
/// Synchronizes the snapshot, at which point the page remains fully visible.
private struct SheetWillDismissObserver: UIViewRepresentable {
    let tabId: UUID
    let viewModel: BrowserViewModel

    func makeUIView(context: Context) -> UIView {
        let view = ObserverView()
        view.delegate = context.coordinator
        // Delay to Next RunLoopMake sure. UIViewController Mounted to View Level
        DispatchQueue.main.async {
            guard let vc = view.findHostingViewController() else { return }
            vc.presentationController?.delegate = context.coordinator
        }
        return view
    }

    func updateUIView(_ uiView: UIView, context: Context) {}

    func makeCoordinator() -> Coordinator {
        Coordinator(tabId: tabId, viewModel: viewModel)
    }

    /// Custom UIView Subcategory, hold delegate Quoted to prevent release
    private class ObserverView: UIView {
        weak var delegate: Coordinator?
    }

    class Coordinator: NSObject, UIAdaptivePresentationControllerDelegate {
        let tabId: UUID
        let viewModel: BrowserViewModel

        init(tabId: UUID, viewModel: BrowserViewModel) {
            self.tabId = tabId
            self.viewModel = viewModel
        }

        /// The sign starts off and then it starts. sheet The image is still full.
        func presentationControllerWillDismiss(_ presentationController: UIPresentationController) {
            // RN Skip exit process when pre-screened
            guard !viewModel.skipNextDisappearSnapshot else {
                viewModel.skipNextDisappearSnapshot = false
                return
            }
            guard let tab = viewModel.tabs.first(where: { $0.id == tabId }),
                  !tab.title.isEmpty else {
                return
            }
            captureSnapshotSync(for: tab)
        }

        private func captureSnapshotSync(for tab: Tab) {
            // Same capture rule as the macOS shell: the tab's own content view,
            // at its own bounds, with no cropping.
            viewModel.captureTabSnapshot(for: tab.id)
        }
    }
}

private extension UIView {
    /// Along responder chain Finds the belongings up UIViewController
    func findHostingViewController() -> UIViewController? {
        var responder: UIResponder? = self
        while let r = responder {
            if let vc = r as? UIViewController { return vc }
            responder = r.next
        }
        return nil
    }
}

// MARK: - Search filtering

enum PhoneTabListFilter {
    static func tabs(
        _ tabs: [Tab],
        query: String,
        displayTitle: (Tab) -> String
    ) -> [Tab] {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else { return tabs }
        return tabs.filter { tab in
            displayTitle(tab).localizedCaseInsensitiveContains(query)
                || (tab.url?.absoluteString.localizedCaseInsensitiveContains(query) ?? false)
        }
    }

    static func bookmarks(
        _ bookmarks: [AppleBrowserBookmarkItem],
        query: String
    ) -> [AppleBrowserBookmarkItem] {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else { return bookmarks }
        return bookmarks.filter { bookmark in
            bookmark.title.localizedCaseInsensitiveContains(query)
                || bookmark.address.localizedCaseInsensitiveContains(query)
        }
    }
}

private struct PhoneTabGroupManagerSheet: View {
    @ObservedObject var viewModel: BrowserViewModel
    @Binding var selectedGroupId: UUID?
    @Environment(\.dismiss) private var dismiss

    @State private var isEditing = false
    @State private var isNewGroupAlertPresented = false
    @State private var newGroupName = ""
    @State private var renamingGroup: TabGroup?
    @State private var renameDraft = ""

    var body: some View {
        VStack(spacing: 14) {
            // Header: Edit pill | "Tab Groups" | Blue checkmark circle
            ZStack {
                Text("Tab Groups")
                    .font(.system(size: 17, weight: .semibold))
                    .foregroundStyle(ActriumTheme.label)

                HStack {
                    Button {
                        dismiss()
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 15, weight: .semibold))
                            .foregroundStyle(ActriumTheme.label)
                            .frame(width: 36, height: 36)
                            .background(
                                Circle()
                                    .fill(Color(.systemBackground))
                                    .overlay(
                                        Circle()
                                            .stroke(Color(.separator).opacity(0.45), lineWidth: 1)
                                    )
                            )
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Close")

                    Spacer()

                    Button {
                        dismiss()
                    } label: {
                        Image(systemName: "checkmark")
                            .font(.system(size: 16, weight: .bold))
                            .foregroundStyle(.white)
                            .frame(width: 36, height: 36)
                            .background(Circle().fill(Color.accentColor))
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Done")
                }
            }

            ScrollView {
                VStack(spacing: 0) {
                    // First default group: cannot be deleted or renamed
                    defaultGroupRow

                    ForEach(viewModel.tabGroups) { group in
                        Divider()
                            .padding(.leading, 52)
                        customGroupRow(group)
                    }
                }
                .background(
                    RoundedRectangle(cornerRadius: 18, style: .continuous)
                        .fill(Color(.secondarySystemGroupedBackground))
                )
            }

            // Bottom pill: "+ New Empty Tab Group"
            Button {
                newGroupName = ""
                isNewGroupAlertPresented = true
            } label: {
                HStack(spacing: 12) {
                    Image(systemName: "plus")
                        .font(.system(size: 18, weight: .medium))
                        .foregroundStyle(Color.accentColor)
                        .frame(width: 24)

                    Text("New Empty Tab Group")
                        .font(.system(size: 16))
                        .foregroundStyle(ActriumTheme.label)

                    Spacer()
                }
                .padding(.horizontal, 18)
                .padding(.vertical, 14)
                .background(
                    Capsule()
                        .fill(Color(.secondarySystemGroupedBackground))
                )
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 16)
        .padding(.top, 16)
        .padding(.bottom, 20)
        .background(Color(.systemBackground).ignoresSafeArea())
        .alert("New Tab Group", isPresented: $isNewGroupAlertPresented) {
            TextField("Group name", text: $newGroupName)
            Button("Cancel", role: .cancel) {}
            Button("Add") {
                let name = newGroupName.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !name.isEmpty else { return }
                let group = viewModel.createGroup(name: name)
                selectedGroupId = group.id
            }
        }
        .alert(
            "Rename Tab Group",
            isPresented: Binding(
                get: { renamingGroup != nil },
                set: { if !$0 { renamingGroup = nil } }
            )
        ) {
            TextField("Group name", text: $renameDraft)
            Button("Cancel", role: .cancel) {
                renamingGroup = nil
            }
            Button("Save") {
                if let group = renamingGroup {
                    let trimmed = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !trimmed.isEmpty {
                        viewModel.updateGroup(groupId: group.id, name: trimmed)
                    }
                }
                renamingGroup = nil
            }
        }
    }

    private var defaultGroupRow: some View {
        Button {
            guard !isEditing else { return }
            selectedGroupId = nil
            dismiss()
        } label: {
            HStack(spacing: 12) {
                Image(systemName: "iphone")
                    .font(.system(size: 17))
                    .foregroundStyle(Color.accentColor)
                    .frame(width: 24)

                Text("No Tab Group")
                    .font(.system(size: 16))
                    .foregroundStyle(ActriumTheme.label)
                    .lineLimit(1)

                Spacer()

                if selectedGroupId == nil {
                    Image(systemName: "checkmark")
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(Color.accentColor)
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func customGroupRow(_ group: TabGroup) -> some View {
        HStack(spacing: 12) {
            Image(systemName: "square.on.square")
                .font(.system(size: 17))
                .foregroundStyle(Color.accentColor)
                .frame(width: 24)

            Text(group.name.isEmpty ? "Untitled" : group.name)
                .font(.system(size: 16))
                .foregroundStyle(ActriumTheme.label)
                .lineLimit(1)

            Spacer()

            if isEditing {
                Button {
                    renameDraft = group.name
                    renamingGroup = group
                } label: {
                    Image(systemName: "pencil")
                        .font(.system(size: 15, weight: .medium))
                        .foregroundStyle(Color.accentColor)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 4)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Rename")

                Button(role: .destructive) {
                    deleteGroup(group)
                } label: {
                    Image(systemName: "trash")
                        .font(.system(size: 15, weight: .medium))
                        .foregroundStyle(.red)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 4)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Delete")
            } else if selectedGroupId == group.id {
                Image(systemName: "checkmark")
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(Color.accentColor)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 14)
        .contentShape(Rectangle())
        .onTapGesture {
            guard !isEditing else { return }
            selectedGroupId = group.id
            dismiss()
        }
        .contextMenu {
            Button {
                renameDraft = group.name
                renamingGroup = group
            } label: {
                Label("Rename", systemImage: "pencil")
            }

            Button(role: .destructive) {
                deleteGroup(group)
            } label: {
                Label("Delete", systemImage: "trash")
            }
        }
    }

    private func deleteGroup(_ group: TabGroup) {
        if selectedGroupId == group.id {
            selectedGroupId = nil
        }
        viewModel.deleteGroup(groupId: group.id)
    }
}
