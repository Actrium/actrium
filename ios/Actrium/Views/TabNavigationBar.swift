import SwiftUI
import ActriumShellUI

/// Overview Navigation bar for mode (intermediate read"Active"icon, in the upper text, select the accentColor, not selected gray)
struct OverviewNavigationBar: View {
    @ObservedObject var viewModel: BrowserViewModel
    let onBack: () -> Void
    let openSettings: () -> Void
    @State private var selectedTab: OverviewTab = .active

    private let height: CGFloat = 44

    enum OverviewTab {
        case active, bookmarks
    }

    var body: some View {
        ZStack(alignment: .center) {
            HStack(spacing: 0) {
                // Left: Return button (text and icon white)
                Button(action: onBack) {
                    HStack(spacing: 6) {
                        Image(systemName: "chevron.left")
                            .font(.system(size: 20, weight: .regular))
                        Text(TM.active.goback())
                            .font(.system(size: 20, weight: .regular))
                    }
                    .foregroundColor(.white)
                    .padding(.horizontal, 18)
                }
                .buttonStyle(.plain)

                Spacer()

                // Right: only settings icons (white) shown
                Button(action: {
                    openSettings()
                }) {
                    Image(systemName: "gearshape.fill")
                        .font(.system(size: 20, weight: .regular))
                        .foregroundColor(.white)
                        .padding(.horizontal, 21.5)
                        .frame(height: height)
                }
                .buttonStyle(.plain)
            }
            .padding(.leading, viewModel.multipleWindowMode ? 0 : 65)

            // Centre: Active / Bookmarks SwitchSwitchButton Styles)
            SegmentedToggle(
                selectedTab: $selectedTab,
                option1: TM.active.activity(),
                option2: TM.active.bookmarks(),
                onOption1: {
                    viewModel.currentSystemTabType = nil
                },
                onOption2: {
                    viewModel.reloadSystemTab(.bookmarks)
                    viewModel.openSystemTab(.bookmarks, additionalProps: nil, replaceAdditionalProps: true)
                    viewModel.currentSystemTabType = .bookmarks
                }
            )
        }
        .frame(height: height)
        .background(Color.black)
        .onChange(of: viewModel.actriumMode) { _, newMode in
            if case .overview = newMode {
                selectedTab = viewModel.currentSystemTabType == .bookmarks ? .bookmarks : .active
            }
        }
    }
}

/// Focus Navigation Bar in Mode
struct FocusModeNavigationBar: View {
    @ObservedObject var viewModel: BrowserViewModel
    @Binding var hoveredTabId: UUID?
    let tabHeight: CGFloat
    let calculateTabWidth: () -> CGFloat
    let availableWidth: CGFloat
    let onBackToOverview: () -> Void

    /// Address editing state for the active Tab, mirroring the macOS
    /// interaction: one editing tab at a time, prefilled with the address, and
    /// submitting through the shared address-resolution path.
    @State private var addressEditingTabId: UUID?
    @State private var addressDraft: String = ""
    @FocusState private var isAddressFieldFocused: Bool

    /// Background colour of the navigation bar — the shared chrome plate.
    private let barColor: Color = ShellTheme.chromePlate.dynamic

    /// Width the strip has for Tabs, after the trailing control capsule.
    private var tabAreaWidth: CGFloat {
        availableWidth - Self.trailingControlsWidth
    }

    /// The macOS fold: outer Tabs narrow to a peek at the strip's ends while
    /// the middle Tabs keep their preferred width, shrinking toward the
    /// compressed floor before the strip falls back to scrolling.
    /// Returns per-Tab widths, or nil when folding cannot fit.
    // MARK: Scroll-driven stacking (the macOS #589 fold)

    /// One Tab's placement in the stacked strip.
    private struct StackSlot {
        /// Left edge in strip coordinates.
        var x: CGFloat
        /// Stacking z-order; Tabs in the flow sit at zero.
        var z: Double
    }

    /// Horizontal offset of the strip's content. Sliding left deepens the
    /// trailing stack and peels layers off the leading one, a little at a
    /// time; sliding right does the opposite. Clamped to the overflow.
    @State private var stripScrollX: CGFloat = 0
    /// Scroll offset where the drag began, so each gesture is relative.
    @GestureState private var stripDragOrigin: CGFloat?

    /// Each stacked layer peels in over this many points of reveal, so a
    /// small slide releases or deepens exactly one layer.
    private static let stackLayerStep: CGFloat = 8

    private var naturalStripWidth: CGFloat {
        let count = viewModel.tabs.count
        guard count > 0 else { return 0 }
        return CGFloat(count) * calculateTabWidth()
            + CGFloat(count - 1) * ShellTheme.tabSeparation
    }

    private var stripOverflow: CGFloat {
        max(0, naturalStripWidth - tabAreaWidth)
    }

    /// The macOS geometry as a function of the scroll offset: every Tab keeps
    /// its full plate. A Tab whose natural position runs past an end slides
    /// onto that end's stack — full width, layered one `stackLayerStep` per
    /// Tab, outermost Tab on top — so the stack's depth tracks the scroll a
    /// few points at a time. Tabs that fit stay in the flow, z zero.
    private func stackLayout() -> [StackSlot] {
        let count = viewModel.tabs.count
        let width = calculateTabWidth()
        let gap = ShellTheme.tabSeparation
        let step = Self.stackLayerStep
        let stripWidth = tabAreaWidth
        let scroll = min(max(stripScrollX, 0), max(stripOverflow, 0))

        var slots: [StackSlot] = []
        for index in 0..<count {
            // Natural position in strip coordinates.
            let naturalX = CGFloat(index) * (width + gap) - scroll

            // Layer numbers from each end: index 0 is the leading stack's
            // outermost Tab; index count-1 the trailing stack's.
            let leadingLayer = index
            let trailingLayer = count - 1 - index
            let leadingSlot = CGFloat(leadingLayer) * step
            let trailingSlot = stripWidth - width - CGFloat(trailingLayer) * step

            var slot = StackSlot(x: naturalX, z: 0)
            if naturalX + width > stripWidth {
                // Overflowing the trailing end: pin to its stack layer, the
                // outermost (rightmost) Tab layered on top of inner ones.
                slot.x = min(naturalX, max(trailingSlot, leadingSlot + width))
                slot.z = 100 + Double(trailingLayer)
            } else if naturalX < 0 {
                // Overflowing the leading end symmetrically.
                slot.x = max(naturalX, min(leadingSlot, trailingSlot))
                slot.z = 100 + Double(leadingLayer)
            }
            slots.append(slot)
        }
        return slots
    }

    /// Slide the strip so the given Tab is fully released from any stack —
    /// the reveal macOS performs when the selection moves.
    private func revealTab(_ tabId: UUID) {
        guard stripOverflow > 0,
              let index = viewModel.tabs.firstIndex(where: { $0.id == tabId })
        else { return }
        let width = calculateTabWidth()
        let gap = ShellTheme.tabSeparation
        let leftEdge = CGFloat(index) * (width + gap)
        let rightEdge = leftEdge + width
        var target = stripScrollX
        if rightEdge - stripScrollX > tabAreaWidth {
            target = rightEdge - tabAreaWidth
        } else if leftEdge - stripScrollX < 0 {
            target = leftEdge
        }
        if target != stripScrollX {
            withAnimation(.easeInOut(duration: 0.2)) {
                stripScrollX = min(max(target, 0), stripOverflow)
            }
        }
    }

    var body: some View {
        ZStack(alignment: .trailing) {
            tabListArea
                .frame(maxHeight: .infinity, alignment: .center)
            trailingButtonsArea
        }
        .frame(height: toolbarHeight)
    }

    /// Whole bar height, matching the macOS toolbar (45).
    private var toolbarHeight: CGFloat { tabHeight }
    /// The strip itself, vertically centred in the bar the way the macOS
    /// chrome centres its 38pt strip in the 45pt toolbar — the tab bottom
    /// never touches the content area below.
    private var stripHeight: CGFloat { ShellTheme.tabStripHeight }

    // MARK: Address editing (macOS interaction)

    /// Prefill follows the macOS rule: the address, else the title — a tab
    /// with no address yet begins empty so the placeholder shows.
    private func editingText(for tab: Tab) -> String {
        if let url = tab.url { return url.absoluteString }
        if tab.appId == nil && tab.systemTabType == nil { return "" }
        return tab.title.isEmpty ? "" : tab.title
    }

    private func enterAddressEditing(tab: Tab) {
        guard tab.id == viewModel.currentTabId else { return }
        addressDraft = editingText(for: tab)
        addressEditingTabId = tab.id
        isAddressFieldFocused = true
    }

    private func submitAddressDraft() {
        let input = addressDraft
        exitAddressEditing()
        guard !input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        viewModel.submitAddress(input)
    }

    private func exitAddressEditing() {
        isAddressFieldFocused = false
        addressEditingTabId = nil
        addressDraft = ""
    }

    /// Secure Access tabWidth
    private var calculateTabWidthSafe: CGFloat? {
        let width = calculateTabWidth()
        return width > 0 ? width : nil
    }

    /// The whole strip: every Tab at full width, placed by `stackLayout`,
    /// clipped to the strip, and slidable. Dragging changes the scroll offset
    /// which the layout reads back as stack depths — releasing and deepening
    /// the ends a layer at a time.
    private var stackedStrip: some View {
        let slots = stackLayout()
        let overflow = stripOverflow
        return ZStack(alignment: .leading) {
            ForEach(Array(viewModel.tabs.enumerated()), id: \.element.id) { index, tab in
                let slot = index < slots.count ? slots[index] : StackSlot(x: 0, z: 0)
                tabItemView(at: index, width: calculateTabWidth())
                    .offset(x: slot.x)
                    .zIndex(slot.z)
                    // Press-and-hold reordering, the same drag contract the
                    // overview grid uses: drag the tab's id, drop it on another
                    // tab to swap slot positions, then tell the runtime.
                    .draggable(tab.id.uuidString)
                    .dropDestination(for: String.self) { items, _ in
                        guard let sourceIdStr = items.first,
                              let sourceId = UUID(uuidString: sourceIdStr),
                              sourceId != tab.id else { return false }
                        withAnimation(.spring(response: 0.35, dampingFraction: 1.0)) {
                            viewModel.swapSlotPositions(tabId1: sourceId, tabId2: tab.id)
                            let tabIds = viewModel.tabsSortedBySlotPosition()
                                .map { $0.tab.id.uuidString }
                            NotificationCenter.default.post(
                                name: .tabsReorderedFromNative,
                                object: nil,
                                userInfo: ["tabIds": tabIds]
                            )
                        }
                        return true
                    }
            }
        }
        .frame(width: max(tabAreaWidth, 0), height: stripHeight, alignment: .leading)
        .clipped()
        .contentShape(Rectangle())
        // Sliding the strip: a short press stays a tap; a drag moves the
        // content, which re-lays the stacks continuously.
        .gesture(
            DragGesture(minimumDistance: 6)
                .updating($stripDragOrigin) { value, state, _ in
                    if state == nil { state = stripScrollX }
                }
                .onChanged { value in
                    guard let origin = stripDragOrigin else { return }
                    stripScrollX = min(max(origin - value.translation.width, 0), max(overflow, 0))
                }
        )
        .onChange(of: viewModel.currentTabId) { _, newTabId in
            // The macOS reveal: selecting a Tab slides the strip just enough
            // to release it from either stack.
            if let newTabId { revealTab(newTabId) }
        }
        .onChange(of: viewModel.tabs.count) { _, _ in
            // The overflow changed (tabs added or closed): keep the offset
            // valid, pinned to the nearer end.
            if stripScrollX > stripOverflow {
                withAnimation(.easeInOut(duration: 0.2)) {
                    stripScrollX = stripOverflow
                }
            }
        }
    }

    // Left button + List of Middle Tabs
    private var tabListArea: some View {
        HStack(spacing: 0) {
            // The strip always lays Tabs at full width. When they overflow,
            // the ends take up the slack as stacks whose depth follows the
            // slide: scroll left, the trailing end layers in a step at a
            // time; scroll right, the leading end peels back the same way.
            stackedStrip
        }
        .padding(.leading, viewModel.multipleWindowMode ? 0 : 65)
        .background(barColor)
    }

    /// Panel toggle plus the grouped controls, which sit flush right.
    private var trailingButtonsArea: some View {
        HStack(spacing: 0) {
            if stripOverflow > 0 {
                scrollFadeGradient
            }
            trailingControlCapsule
        }
    }

    /// New tab and view switch share one glass capsule at the far right of the
    /// bar. Header-role metrics (16pt glyphs in 34pt controls) match the macOS
    /// toolbar buttons; the two controls sit wider apart for finger targets.
    private var trailingControlCapsule: some View {
        HStack(spacing: 12) {
            newTabButton
            viewSwitchButton
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(Capsule().fill(.ultraThinMaterial))
        .overlay(Capsule().strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.5))
        .padding(.trailing, 6)
    }

    private var newTabButton: some View {
        Button(action: {
            withAnimation(.easeOut(duration: 0.3)) {
                let newTab = viewModel.addNewTab()
                viewModel.switchToTab(id: newTab.id)
            }
        }) {
            Image(systemName: "plus")
                .font(.system(size: 16, weight: .medium))
                .foregroundColor(ShellTheme.label.dynamic)
                .frame(width: 34, height: 34)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("New Tab")
    }

    private var viewSwitchButton: some View {
        Button(action: onBackToOverview) {
            Image(systemName: "rectangle.grid.2x2.fill")
                .font(.system(size: 16, weight: .medium))
                .foregroundColor(ShellTheme.label.dynamic)
                .frame(width: 34, height: 34)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Tab Overview")
    }

    /// Width the trailing controls occupy, so the strip knows its budget.
    /// Two 34pt controls, 12pt apart, in the capsule's 8pt side padding plus
    /// the 6pt trailing margin.
    private static let trailingControlsWidth: CGFloat = 34 * 2 + 12 + 16 + 6

    private var scrollFadeGradient: some View {
        LinearGradient(
            gradient: Gradient(colors: [
                Color.clear,
                barColor
            ]),
            startPoint: .leading,
            endPoint: .trailing
        )
        .frame(width: 50)
        .allowsHitTesting(false)
    }

    // Tab Contents
    @ViewBuilder
    /// Built as a separate function: the full argument list plus the closures
    /// is more than the type checker digests in one expression.
    private func tabItemView(at index: Int, width: CGFloat? = nil) -> some View {
        let tab = viewModel.tabs[index]
        let isActive = tab.id == viewModel.currentTabId
        let isEditing = isActive && addressEditingTabId == tab.id
        return TabItemView(
            tab: tab,
            isActive: isActive,
            isHovered: tab.id == hoveredTabId,
            width: width ?? calculateTabWidth(),
            tabHeight: stripHeight,
            isLeadingEdge: index == 0,
            isTrailingEdge: index == viewModel.tabs.count - 1,
            tabsCount: viewModel.tabs.count,
            onSelect: { viewModel.switchToTab(id: tab.id) },
            onClose: { viewModel.closeTab(id: tab.id) },
            onToggleBookmark: { toggleBookmark(tab: tab) },
            onCloseOtherTabs: { viewModel.closeOtherTabs(keepTabId: tab.id) },
            isAddressEditing: isEditing,
            addressText: $addressDraft,
            isAddressFocused: $isAddressFieldFocused,
            onEnterAddressEditing: { enterAddressEditing(tab: tab) },
            onSubmitAddress: submitAddressDraft,
            onExitAddressEditing: exitAddressEditing
        )
    }

    private func toggleBookmark(tab: Tab) {
        let newBookmarkStatus = !tab.isBookmarked
        if let index = viewModel.tabs.firstIndex(where: { $0.id == tab.id }) {
            viewModel.tabs[index].isBookmarked = newBookmarkStatus
            viewModel.scheduleSaveTabs()
        }
        NotificationCenter.default.post(
            name: .tabBookmarkChangedFromNative,
            object: nil,
            userInfo: tab.runtimeBookmarkChangedUserInfo(
                isBookmarked: newBookmarkStatus
            )
        )
    }
}

/// Single Tab Item View
struct TabItemView: View {
    let tab: Tab
    let isActive: Bool
    let isHovered: Bool
    let width: CGFloat
    let tabHeight: CGFloat
    /// Whether this Tab is the strip's leading/trailing edge: macOS gives edge
    /// Tabs the larger outer corners (8) and keeps inner corners at 6.
    var isLeadingEdge = false
    var isTrailingEdge = false
    let tabsCount: Int
    let onSelect: () -> Void
    let onClose: () -> Void
    let onToggleBookmark: () -> Void
    let onCloseOtherTabs: () -> Void

    /// Address editing, the macOS interaction: tapping the active Tab turns it
    /// into an editor over the same plate — magnifier glyph, the shared
    /// placeholder, the focus ring hugging the tab's own shape — while a tap
    /// on an inactive Tab still selects it.
    var isAddressEditing = false
    var addressText: Binding<String>?
    var isAddressFocused: FocusState<Bool>.Binding?
    var onEnterAddressEditing: (() -> Void)?
    var onSubmitAddress: (() -> Void)?
    var onExitAddressEditing: (() -> Void)?

    var body: some View {
        tabContent
            .padding(.horizontal, 12)
            // Fully rounded plate, 38pt strip centred in the 45pt bar — the
            // macOS geometry. Edge Tabs carry the larger outer corners.
            .frame(width: width, height: tabHeight)
            .background(
                UnevenRoundedRectangle(
                    cornerRadii: .init(
                        topLeading: isLeadingEdge ? ShellTheme.edgeTabCornerRadius : ShellTheme.tabCornerRadius,
                        bottomLeading: isLeadingEdge ? ShellTheme.edgeTabCornerRadius : ShellTheme.tabCornerRadius,
                        bottomTrailing: isTrailingEdge ? ShellTheme.edgeTabCornerRadius : ShellTheme.tabCornerRadius,
                        topTrailing: isTrailingEdge ? ShellTheme.edgeTabCornerRadius : ShellTheme.tabCornerRadius
                    ),
                    style: .continuous
                )
                .fill(isActive ? ShellTheme.activeTabPlate.dynamic : ShellTheme.inactiveTabPlate.dynamic)
            )
            .contentShape(Rectangle())
            .onTapGesture {
                if isActive && !isAddressEditing {
                    onEnterAddressEditing?()
                } else if !isActive {
                    onSelect()
                }
            }
            // macOS address focus ring: the tab's own shape, expanded 2.5pt,
            // with a 4pt softened-accent stroke plus a 0.5pt inner highlight.
            .overlay {
                if isAddressEditing {
                    let ringShape = UnevenRoundedRectangle(
                        cornerRadii: .init(
                            topLeading: isLeadingEdge ? ShellTheme.edgeTabCornerRadius : ShellTheme.tabCornerRadius,
                            bottomLeading: isLeadingEdge ? ShellTheme.edgeTabCornerRadius : ShellTheme.tabCornerRadius,
                            bottomTrailing: isTrailingEdge ? ShellTheme.edgeTabCornerRadius : ShellTheme.tabCornerRadius,
                            topTrailing: isTrailingEdge ? ShellTheme.edgeTabCornerRadius : ShellTheme.tabCornerRadius
                        ),
                        style: .continuous
                    )
                    ZStack {
                        ringShape
                            .inset(by: -2.5)
                            .strokeBorder(
                                ShellTheme.addressFocusAccent.dynamic.opacity(0.88),
                                lineWidth: 4
                            )
                            .shadow(
                                color: ShellTheme.addressFocusAccent.dynamic.opacity(0.12),
                                radius: 2
                            )
                        ringShape
                            .inset(by: 1.5)
                            .strokeBorder(.white.opacity(0.48), lineWidth: 0.5)
                    }
                    .padding(.horizontal, ShellTheme.tabSeparation)
                    .animation(.easeOut(duration: 0.12), value: isAddressEditing)
                    .allowsHitTesting(false)
                }
            }
            .contextMenu {
                if tab.title != TM.active.blackTab() {
                    Button {
                        onToggleBookmark()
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

                if tabsCount > 1 {
                    Divider()
                    Button(role: .destructive) {
                        onCloseOtherTabs()
                    } label: {
                        Label(TM.tabContextMenu.closeOtherTabs(), systemImage: "xmark")
                    }
                }
            }
    }

    private var tabContent: some View {
        Group {
            if isActive {
                activeContent
            } else {
                inactiveContent
            }
        }
    }

    /// The active Tab carries the address surface, like the macOS strip: the
    /// settled address (or title) when resting, the editor with the shared
    /// placeholder once tapped.
    private var activeContent: some View {
        HStack(spacing: 7) {
            if isAddressEditing {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(ShellTheme.secondaryLabel.dynamic)
                    .frame(width: 15)
            } else {
                // The shared shield badge rides ahead of the identity glyph,
                // the same slot the macOS active tab gives it.
                ShellSecurityBadge(state: tab.securityState)
                tabIdentityGlyph
            }

            if isAddressEditing, let addressText, let isAddressFocused {
                ZStack(alignment: .leading) {
                    if addressText.wrappedValue.isEmpty {
                        Text(ShellTheme.addressPlaceholder)
                            .font(.system(size: 13))
                            .foregroundStyle(ShellTheme.secondaryLabel.dynamic)
                            .lineLimit(1)
                            .truncationMode(.tail)
                            .allowsHitTesting(false)
                    }
                    TextField("", text: addressText)
                        .font(.system(size: 13))
                        .foregroundStyle(ShellTheme.label.dynamic)
                        .focused(isAddressFocused)
                        .onSubmit { onSubmitAddress?() }
                        .onChange(of: isAddressFocused.wrappedValue) { _, focused in
                            if !focused { onExitAddressEditing?() }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            } else {
                // Resting: the address when there is one, else the page title —
                // the macOS addressDisplayText rule.
                Text(displayText)
                    .font(.system(size: 12.5))
                    .foregroundStyle(ShellTheme.label.dynamic)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            if !isAddressEditing {
                Button(action: onClose) {
                    Image(systemName: "xmark")
                        .font(.system(size: 12))
                        .foregroundColor(ShellTheme.label.dynamic)
                }
                .buttonStyle(.plain)
            }
        }
    }

    private var inactiveContent: some View {
        HStack(spacing: 8) {
            Text(tab.title.isEmpty ? TM.active.blackTab() : (tab.status == .dead ? "\(tab.title)(\(TM.tabStatus.serverClosed()))" : tab.title))
                .font(.system(size: 13))
                .foregroundColor(ShellTheme.secondaryLabel.dynamic)
                .lineLimit(1)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .leading)

            Button(action: onClose) {
                Image(systemName: "xmark")
                    .font(.system(size: 12))
                    .foregroundColor(ShellTheme.secondaryLabel.dynamic)
            }
            .buttonStyle(.plain)
        }
    }

    /// The settled text the active Tab shows: the address when there is one,
    /// else the title (macOS `addressDisplayText`).
    private var displayText: String {
        if let url = tab.url, !url.absoluteString.isEmpty {
            return url.absoluteString
        }
        return tab.title.isEmpty ? TM.active.blackTab() : tab.title
    }

    private var tabIdentityGlyph: some View {
        Image(systemName: tabFallbackSymbol)
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(ShellTheme.secondaryLabel.dynamic)
            .frame(width: 15)
    }

    private var tabFallbackSymbol: String {
        if let icon = tab.icon, !icon.isEmpty { return icon }
        if let systemType = tab.systemTabType { return systemType.icon }
        if tab.url != nil { return "globe" }
        return "doc.text"
    }
}

// MARK: - Toggle control for the sub-section of the adaptation width

/// The width of the collection subview PreferenceKey
private struct SegmentWidthPreferenceKey: PreferenceKey {
    static var defaultValue: [CGFloat] = []
    static func reduce(value: inout [CGFloat], nextValue: () -> [CGFloat]) {
        value.append(contentsOf: nextValue())
    }
}

/// Double-part togler control for adapting text width
/// Text width adapted to the text, does not wrap lines, and the whole is shown in centre
struct SegmentedToggle: View {
    @Binding var selectedTab: OverviewNavigationBar.OverviewTab
    let option1: String
    let option2: String
    let onOption1: () -> Void
    let onOption2: () -> Void

    @State private var segmentWidths: [CGFloat] = [0, 0]
    private let height: CGFloat = 44
    private let horizontalPadding: CGFloat = 20

    private var segmentWidth: CGFloat {
        max(segmentWidths[0], segmentWidths[1])
    }

    private var totalWidth: CGFloat {
        segmentWidth * 2
    }

    var body: some View {
        ZStack(alignment: .center) {
            // The big capsule of the background.
            Capsule()
                .fill(Color(hex: "#3C3C4399"))
                .frame(width: totalWidth, height: height)

            // Moveable selected highlight capsules
            Capsule()
                .fill(Color(hex: "#121216"))
                .frame(width: segmentWidth - 8, height: height - 8)
                .offset(x: selectedTab == .active ? -segmentWidth/2 : segmentWidth/2)
                .animation(.spring(response: 0.28, dampingFraction: 0.9), value: selectedTab)

            // Button Stack
            HStack(spacing: 0) {
                Button(action: {
                    selectedTab = .active
                    onOption1()
                }) {
                    Text(option1)
                        .font(.system(size: 16, weight: .medium))
                        .lineLimit(1)
                        .fixedSize()
                        .padding(.horizontal, horizontalPadding)
                        .frame(height: height)
                        .foregroundColor(selectedTab == .active ? Color.accentColor : Color.gray)
                }
                .buttonStyle(.plain)
                .background(
                    GeometryReader { geo in
                        Color.clear.preference(
                            key: SegmentWidthPreferenceKey.self,
                            value: [geo.size.width]
                        )
                    }
                )

                Button(action: {
                    selectedTab = .bookmarks
                    onOption2()
                }) {
                    Text(option2)
                        .font(.system(size: 16, weight: .medium))
                        .lineLimit(1)
                        .fixedSize()
                        .padding(.horizontal, horizontalPadding)
                        .frame(height: height)
                        .foregroundColor(selectedTab == .bookmarks ? Color.accentColor : Color.gray)
                }
                .buttonStyle(.plain)
                .background(
                    GeometryReader { geo in
                        Color.clear.preference(
                            key: SegmentWidthPreferenceKey.self,
                            value: [geo.size.width]
                        )
                    }
                )
            }
            .frame(width: totalWidth, height: height)
        }
        .frame(width: totalWidth, height: height)
        .onPreferenceChange(SegmentWidthPreferenceKey.self) { widths in
            if widths.count >= 2 {
                segmentWidths = [widths[0], widths[1]]
            }
        }
    }
}
