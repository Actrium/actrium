import SwiftUI
import ActriumCore

/// Safari-style tab switcher — the "edit view" of the shell.
///
/// Layout follows the iOS Safari tab switcher: circular search and overflow
/// controls on top, a grid of page cards (each with a close badge and its title
/// underneath), and a bottom row of new-tab, an Active/Bookmarks segment and a
/// done button.
struct PhoneTabListView: View {
    @State private var exportLogs = false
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
    /// The tab group the grid is filtered to; nil is the ungrouped entry,
    /// which shows only tabs that do not belong to a group.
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

    private let controlSize: CGFloat = ActriumTheme.Metrics.iosControlHeight

    init(
        viewModel: BrowserViewModel,
        historyVM: HistoryViewModel,
        animation: Namespace.ID,
        onSelect: @escaping (Tab) -> Void,
        onDone: @escaping () -> Void
    ) {
        self.viewModel = viewModel
        self.historyVM = historyVM
        self.animation = animation
        self.onSelect = onSelect
        self.onDone = onDone
        _selectedGroupId = State(
            initialValue: PhoneTabListFilter.initialGroupId(
                for: viewModel.currentTab,
                groups: viewModel.tabGroups
            )
        )
    }

    /// Bookmarks are URL-keyed and live independently of open tabs, so a
    /// favorite stays in this list after its tab is closed.
    private var bookmarks: [AppleBrowserBookmarkItem] {
        viewModel.bookmarks
    }

    private var hasSearchQuery: Bool {
        !searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private var visibleTabs: [Tab] {
        PhoneTabListFilter.tabs(
            viewModel.tabs,
            inGroup: selectedGroupId,
            query: searchText,
            displayTitle: viewModel.displayTitle(for:)
        )
    }

    private var visibleBookmarks: [AppleBrowserBookmarkItem] {
        PhoneTabListFilter.bookmarks(bookmarks, query: searchText)
    }

    var body: some View {
        // The grid fills the full screen so cards scroll underneath the
        // floating Liquid Glass top and bottom controls like iOS Safari.
        activeGrid
            .modifier(ErrorReportExporter(requested: $exportLogs))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(ActriumTheme.workspaceBackground.ignoresSafeArea())
            .onAppear {
                viewModel.refreshBookmarks()
            }
            .onChange(of: viewModel.tabGroups.map(\.id)) { _, groupIds in
                if let selectedGroupId, !groupIds.contains(selectedGroupId) {
                    self.selectedGroupId = nil
                }
            }
            .alert("New Tab Group", isPresented: $isNewGroupAlertPresented) {
                TextField("Group name", text: $groupNameDraft)
                Button("Cancel", role: .cancel) {}
                Button("Create") {
                    let name = groupNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                    let group = viewModel.createGroup(name: name)
                    withAnimation(.snappy(duration: 0.22)) {
                        selectedGroupId = group.id
                    }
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
        GlassEffectContainer(spacing: ActriumTheme.Metrics.iosControlSpacing) {
            HStack(spacing: ActriumTheme.Metrics.iosControlSpacing) {
                if isSearchActive {
                    searchField
                        .frame(maxWidth: .infinity)

                    circleControl("xmark", accessibility: "Cancel", action: dismissSearch)
                } else {
                    circleControl("magnifyingglass", accessibility: TM.active.search(), action: openSearch)

                    Spacer(minLength: 0)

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
                            Label("Add All Tabs to Favorites", systemImage: "star")
                        }

                        Divider()

                        Button("Export Logs") { exportLogs = true }
                        Button {
                            openSystemSettings()
                        } label: {
                            Label(SystemTabType.settings.title, systemImage: SystemTabType.settings.icon)
                        }
                    } label: {
                        circleGlyph("ellipsis")
                    }
                    .asGlassEffect(in: Circle(), interactive: true)
                }
            }
        }
        .padding(.horizontal, 20)
        .padding(.top, 6)
        .padding(.bottom, 6)
    }

    private var searchField: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .font(ActriumTheme.Typography.iosControlGlyph)
                .foregroundStyle(ActriumTheme.secondaryLabel)

            TextField("Search", text: $searchText)
                .textFieldStyle(.plain)
                .font(ActriumTheme.Typography.iosAddressEditing)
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
                        .font(ActriumTheme.Typography.iosControlGlyph)
                        .foregroundStyle(ActriumTheme.secondaryLabel)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear Search")
            }
        }
        .padding(.horizontal, 14)
        .frame(height: controlSize)
        .asGlassEffect(in: Capsule(), interactive: true)
    }

    // MARK: - Active grid

    private var activeGrid: some View {
        ScrollViewReader { proxy in
            ScrollView {
                if visibleTabs.isEmpty {
                    if hasSearchQuery {
                        noResultsState
                    } else {
                        emptyState
                    }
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
                    .padding(.top, 10)
                    Color.clear.frame(height: 16).id("bottomSpacer")
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .safeAreaInset(edge: .top, spacing: 0) {
                topBar
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                bottomBar
            }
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
                                guard let tab = viewModel.openBookmark(
                                    bookmark,
                                    groupId: selectedGroupId
                                ) else { return }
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

    private struct GroupEntry {
        let id: UUID?
        let title: String

        var scrollID: String {
            PhoneTabListView.groupScrollID(id)
        }
    }

    private static func groupScrollID(_ id: UUID?) -> String {
        id?.uuidString ?? "ungrouped"
    }

    private var allGroupEntries: [GroupEntry] {
        // The unnamed entry shows ungrouped tabs, so label it with their live
        // count instead of a group name (Safari-style "2 Tabs").
        let ungroupedCount = PhoneTabListFilter.ungroupedCount(in: viewModel.tabs)
        var entries = [GroupEntry(id: nil, title: Self.tabCountTitle(for: ungroupedCount))]
        for group in viewModel.tabGroups {
            entries.append(
                GroupEntry(
                    id: group.id,
                    title: group.name.isEmpty ? "Tab Group" : group.name
                )
            )
        }
        return entries
    }

    private static func tabCountTitle(for count: Int) -> String {
        count == 1 ? "1 Tab" : "\(count) Tabs"
    }

    private var bottomBar: some View {
        GlassEffectContainer(spacing: ActriumTheme.Metrics.iosControlSpacing) {
            HStack(spacing: ActriumTheme.Metrics.iosControlSpacing) {
                circleControl("plus", accessibility: "New Tab", action: addTab)

                groupSwitcher
                    .frame(maxWidth: .infinity)

                Button(action: onDone) {
                    Image(systemName: "checkmark")
                        .font(.system(size: 19, weight: .semibold))
                        .foregroundStyle(.white)
                        .frame(width: controlSize, height: controlSize)
                }
                .asGlassEffect(in: Circle(), tint: .accentColor, interactive: true)
                .accessibilityLabel("Done")
            }
        }
        .animation(.spring(response: 0.28, dampingFraction: 0.85), value: isScrubbingGroups)
        .padding(.horizontal, 20)
        .padding(.top, 6)
        .padding(.bottom, ActriumTheme.Metrics.iosControlBottomPadding)
    }

    /// Safari-style floating Liquid Glass tab-group switcher:
    /// - 1 entry (no groups): fills the capsule width without an inner plate.
    /// - 2 entries: splits the capsule evenly with a high-contrast active pill.
    /// - 3+ entries: renders every group in a horizontal scroll row (3 short
    ///   groups fit side-by-side; additional or longer groups scroll smoothly
    ///   and auto-center on selection).
    private var groupSwitcher: some View {
        let entries = allGroupEntries
        let showsSelectionPlate = entries.count > 1

        return GeometryReader { geo in
            let innerWidth = max(0, geo.size.width - 8)
            if entries.count <= 2 {
                HStack(spacing: 4) {
                    ForEach(entries, id: \.scrollID) { entry in
                        groupOption(
                            id: entry.id,
                            title: entry.title,
                            showsSelectionPlate: showsSelectionPlate
                        )
                    }
                }
                .padding(4)
                .frame(width: geo.size.width, height: geo.size.height)
            } else {
                let minItemWidth = max(64, floor((innerWidth - 8) / 3))
                ScrollViewReader { proxy in
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 4) {
                            ForEach(entries, id: \.scrollID) { entry in
                                groupOption(
                                    id: entry.id,
                                    title: entry.title,
                                    showsSelectionPlate: true,
                                    minWidth: minItemWidth
                                )
                                .id(entry.scrollID)
                            }
                        }
                        .padding(4)
                    }
                    .onAppear {
                        proxy.scrollTo(Self.groupScrollID(selectedGroupId), anchor: .center)
                    }
                    .onChange(of: selectedGroupId) { _, newId in
                        withAnimation(.snappy(duration: 0.22)) {
                            proxy.scrollTo(Self.groupScrollID(newId), anchor: .center)
                        }
                    }
                }
                .frame(width: geo.size.width, height: geo.size.height)
                .clipShape(Capsule())
            }
        }
        .frame(maxWidth: .infinity)
        .frame(height: controlSize)
        .asGlassEffect(in: Capsule(), interactive: true)
    }

    private func groupOption(
        id: UUID?,
        title: String,
        showsSelectionPlate: Bool,
        minWidth: CGFloat? = nil
    ) -> some View {
        let isSelected = selectedGroupId == id
        return Button {
            guard !isScrubbingGroups else { return }
            withAnimation(.snappy(duration: 0.22)) {
                selectedGroupId = id
            }
        } label: {
            Text(title)
                .font(.system(size: 14.5, weight: isSelected ? .semibold : .medium))
                .foregroundStyle(isSelected ? ActriumTheme.label : ActriumTheme.secondaryLabel)
                .lineLimit(1)
                .minimumScaleFactor(minWidth == nil ? 0.8 : 0.9)
                .padding(.horizontal, 12)
                .frame(
                    minWidth: minWidth,
                    maxWidth: minWidth == nil ? .infinity : 148
                )
                .frame(height: controlSize - 8)
                .background {
                    if isSelected && showsSelectionPlate {
                        Capsule()
                            .fill(Color.themed(light: "#00000024", dark: "#FFFFFF3D"))
                            .overlay {
                                Capsule()
                                    .strokeBorder(
                                        Color.themed(light: "#00000014", dark: "#FFFFFF29"),
                                        lineWidth: 0.5
                                    )
                            }
                            .matchedGeometryEffect(id: "selectedGroupPill", in: segmentNamespace)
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
            circleGlyph(symbol)
        }
        .asGlassEffect(in: Circle(), interactive: true)
        .accessibilityLabel(accessibility)
    }

    private func circleGlyph(_ symbol: String) -> some View {
        Image(systemName: symbol)
            .font(ActriumTheme.Typography.iosControlGlyph)
            .foregroundStyle(ActriumTheme.label)
            .frame(width: controlSize, height: controlSize)
    }

    // MARK: - Actions

    private func addTab() {
        let newTab = viewModel.addNewTab(groupId: selectedGroupId)
        viewModel.switchToTab(id: newTab.id)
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

    /// Copies every visible Tab's address in the selected group, one per line.
    private func copyAllTabURLs() {
        let urls = visibleTabs.compactMap { $0.url?.absoluteString }
        guard !urls.isEmpty else { return }
        UIPasteboard.general.string = urls.joined(separator: "\n")
    }

    /// Bookmarks every visible tab in the selected group that supports it. The
    /// write helpers skip addresses that are already bookmarked, so the bulk
    /// action never rewrites an existing bookmark's title or other metadata.
    private func bookmarkAllTabs() {
        for tab in visibleTabs where tab.supportsBookmark {
            _ = viewModel.addBookmarkQuietly(for: tab)
        }
        viewModel.refreshBookmarks()
    }

    /// Settings jumps straight to this app's page in the system Settings app
    /// instead of opening the in-app Settings document.
    private func openSystemSettings() {
        guard let settingsURL = URL(string: UIApplication.openSettingsURLString) else { return }
        UIApplication.shared.open(settingsURL)
    }

    private func closeAllTabs() {
        withAnimation(.spring(response: 0.35, dampingFraction: 0.8)) {
            for tab in visibleTabs where tab.id != viewModel.currentTabId {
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
        viewModel.openHistoryEntry(url, inNewTab: true, groupId: tab.groupId)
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
                    } else if tab.isPhoneStartPage {
                        PhoneStartPageCardPreview(
                            bookmarks: Array(viewModel.bookmarks.prefix(24))
                        )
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
                    AsyncImage(url: url) { phase in
                        if let image = phase.image {
                            image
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
                        AsyncImage(url: url) { phase in
                            if let image = phase.image {
                                image
                                    .resizable()
                                    .scaledToFit()
                            } else {
                                RoundedRectangle(cornerRadius: 7)
                                    .fill(ActriumTheme.tabContentBackground)
                                    .overlay(
                                        Image(systemName: "globe")
                                            .font(.system(size: 14))
                                            .foregroundStyle(ActriumTheme.secondaryLabel)
                                    )
                            }
                        }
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

/// Scaled-down preview of the phone start page for New Tab cards in the
/// tab switcher. `PhoneStartPageView` is pure SwiftUI (no WKWebView or RN
/// root view), so `captureTabSnapshot` has no UIKit surface to snapshot.
private struct PhoneStartPageCardPreview: View {
    let bookmarks: [AppleBrowserBookmarkItem]

    private static let virtualWidth: CGFloat = 390

    var body: some View {
        GeometryReader { geometry in
            let width = max(geometry.size.width, 1)
            let height = max(geometry.size.height, 1)
            let scale = width / Self.virtualWidth
            let virtualHeight = height / max(scale, 0.01)

            PhoneStartPageView(
                bookmarks: bookmarks,
                historyItems: [],
                onOpen: { _ in }
            )
            .padding(.top, 12)
            .frame(width: Self.virtualWidth, height: virtualHeight, alignment: .top)
            .background(ActriumTheme.workspaceBackground)
            .scaleEffect(scale, anchor: .topLeading)
            .frame(width: width, height: height, alignment: .topLeading)
            .clipped()
        }
    }
}

struct PhoneBrowserView: View {
    let tab: Tab
    @ObservedObject var viewModel: BrowserViewModel
    var historyVM: HistoryViewModel

    /// The runtime-hosted Library and Discovery pages paint their own page
    /// colour. Matching it behind the safe-area strips keeps those strips
    /// reading as one full-screen surface instead of the black letterbox used
    /// by web and Guest pages.
    private var pageBackground: Color {
        switch tab.systemTabType {
        case .bookmarks, .history: return ActriumTheme.libraryPageBackground
        case .actrDiscovery: return ActriumTheme.discoveryPageBackground
        default: return Color.black
        }
    }

    private var pageSafeAreaInsets: RuntimeSafeAreaInsets {
        let windowInsets = UIApplication.shared.keyWindowSafeAreaInsets
        let toolbarInset = ActriumTheme.Metrics.iosTopToolbarInset
        return RuntimeSafeAreaInsets(
            top: windowInsets.top + toolbarInset,
            right: windowInsets.right,
            bottom: windowInsets.bottom,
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
            .background(pageBackground)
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

    static func tabs(
        _ tabs: [Tab],
        inGroup selectedGroupId: UUID?,
        query: String,
        displayTitle: (Tab) -> String
    ) -> [Tab] {
        let matched = Self.tabs(tabs, query: query, displayTitle: displayTitle)
        guard let selectedGroupId else {
            return matched.filter { $0.groupId == nil }
        }
        return matched.filter { $0.groupId == selectedGroupId }
    }

    static func ungroupedCount(in tabs: [Tab]) -> Int {
        tabs.filter { $0.groupId == nil }.count
    }

    static func initialGroupId(for currentTab: Tab?, groups: [TabGroup]) -> UUID? {
        guard let groupId = currentTab?.groupId,
              groups.contains(where: { $0.id == groupId }) else {
            return nil
        }
        return groupId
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
