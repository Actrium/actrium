import SwiftUI
import ActriumShellUI

/// The strip end a folded Tab pins to.
enum ToolbarAccordionEdge: Equatable {
    case leading
    case trailing
}

/// Reports the strip's scroll offset from a marker at the content's head.
struct ScrollOffsetPreferenceKey: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = nextValue()
    }
}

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
    /// Per-Tab widths (the active Tab is the wide one); solved by the host.
    let tabWidths: [CGFloat]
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

    /// The strip's scroll offset, read from a marker at the content's head;
    /// folding and covering solve from it, exactly as macOS reads its scroll
    /// geometry.
    @State private var contentOffsetX: CGFloat = 0
    private var scrollOffsetKey = ScrollOffsetPreferenceKey.self

    /// The macOS strip: a real horizontal ScrollView whose content lays Tabs
    /// at full slot width with the constant 4pt gap. Tabs that the scroll has
    /// pushed past an end pin there — plate narrowed, title fading — and the
    /// neighbouring Tab covers them through a gradient head. The scroll
    /// itself releases and re-folds continuously, a few points at a time.
    private var scrollDrivenStrip: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: ShellTheme.tabSeparation) {
                    GeometryReader { geo in
                        Color.clear.preference(
                            key: scrollOffsetKey,
                            value: -geo.frame(in: .named("stripScroll")).minX
                        )
                    }
                    .frame(width: 0, height: 0)

                    let presentations = accordionPresentations(
                        slotCount: viewModel.tabs.count
                    )
                    ForEach(Array(viewModel.tabs.enumerated()), id: \.element.id) { index, tab in
                        renderedTabItem(
                            index: index,
                            presentation: index < presentations.count
                                ? presentations[index]
                                : AccordionPresentation()
                        )
                        .id(tab.id)
                    }
                    Color.clear.frame(width: 8)
                }
                .padding(.vertical, (toolbarHeight - stripHeight) / 2)
            }
            .coordinateSpace(name: "stripScroll")
            .onPreferenceChange(scrollOffsetKey) { value in
                contentOffsetX = value
            }
            .onChange(of: viewModel.currentTabId) { _, newTabId in
                guard let newTabId else { return }
                withAnimation(.easeInOut(duration: 0.16)) {
                    proxy.scrollTo(newTabId, anchor: .center)
                }
            }
            // The macOS rest state: the overflow splits to both ends, so
            // each end carries a pinned, narrowed Tab with its contour
            // layers — the fold is visible without scrolling first. Sliding
            // then trades depth between the ends.
            .onAppear { centreTheStrip(proxy) }
            .onChange(of: viewModel.tabs.count) { _, _ in centreTheStrip(proxy) }
        }
    }

    /// Centres the strip's content so the overflow folds at BOTH ends — the
    /// macOS rest state. A middle Tab centred leaves half the overflow on each
    /// side, which the accordion solver turns into one pinned Tab (and its
    /// contour layers) at each end.
    private func centreTheStrip(_ proxy: ScrollViewProxy) {
        let count = viewModel.tabs.count
        guard count > 0 else { return }
        let middle = viewModel.tabs[count / 2]
        withAnimation(.easeInOut(duration: 0.2)) {
            proxy.scrollTo(middle.id, anchor: .center)
        }
    }

    /// One Tab's accordion state, solved from its slot's position under the
    /// current scroll — the macOS `toolbarAccordionTabPresentation` rule:
    /// folding begins with the first clipped pixel and is continuous both
    /// ways, so reversing the scroll peels the fold open with no threshold.
    private struct AccordionPresentation {
        /// Offset applied to the plate: pins an overflowing Tab to the edge.
        var offsetX: CGFloat = 0
        /// The narrowed plate width; nil keeps the slot width.
        var pinnedWidth: CGFloat?
        /// 0…1 collapse of the pinned plate.
        var collapseProgress: CGFloat = 0
        /// The edge this Tab is pinned to.
        var edge: ToolbarAccordionEdge?
        /// How far the neighbour has slid onto this Tab's narrowed plate.
        var overlapProgress: CGFloat = 0
        /// The edge whose Tab is covering this one.
        var coverEdge: ToolbarAccordionEdge?
        /// How many Tabs are pinned at the same end.
        var stackDepth: Int = 0

        var isFolded: Bool { edge != nil }
        var titleOpacity: Double { Double(max(0, 1 - collapseProgress * 2)) }
    }

    /// Solves every Tab at once so covering neighbours can be marked: the
    /// Tab next to a pinned one is the cover, and its head fades through the
    /// gradient mask as it slides onto the narrowed plate — macOS's soft
    /// cover rather than a hard clip.
    private func accordionPresentations(slotCount: Int) -> [AccordionPresentation] {
        let gap = ShellTheme.tabSeparation
        let stripWidth = tabAreaWidth
        let edgeInset: CGFloat = 2
        let leadingEdge = edgeInset
        let trailingEdge = max(leadingEdge, stripWidth - edgeInset)
        let epsilon: CGFloat = 0.001

        var result = Array(repeating: AccordionPresentation(), count: slotCount)
        guard slotCount > 0, slotWidth(0) > 0 else { return result }

        // Slot bounds in viewport coordinates under the current scroll; slots
        // accumulate each Tab's own width.
        let slotMinX: (Int) -> CGFloat = { index in
            contentMinX(index) - contentOffsetX
        }

        for index in 0..<slotCount {
            let width = slotWidth(index)
            let minX = slotMinX(index)
            let maxX = minX + width
            // Only a Tab that is PARTLY clipped pins to its end — the fold
            // starts with the first clipped pixel. Tabs that have scrolled
            // fully past an edge stay in the content and leave the viewport
            // naturally: pinning them too would pile every overflowed Tab
            // onto the same edge point instead of one pinned Tab per end.
            if maxX <= leadingEdge || minX >= trailingEdge { continue }
            let leadingOverflow = max(0, leadingEdge - minX - epsilon)
            let trailingOverflow = max(0, maxX - trailingEdge - epsilon)
            guard leadingOverflow > 0 || trailingOverflow > 0 else { continue }
            if leadingOverflow > 0 && trailingOverflow > 0 { continue }

            if leadingOverflow > 0 {
                let pinned = max(24, width - leadingOverflow)
                result[index] = AccordionPresentation(
                    offsetX: leadingEdge - minX,
                    pinnedWidth: pinned,
                    collapseProgress: min(1, leadingOverflow / width),
                    edge: .leading,
                    stackDepth: leadingStackDepth(slotCount: slotCount)
                )
                // The right neighbour is the incoming cover.
                let coverIndex = index + 1
                if coverIndex < slotCount, !result[coverIndex].isFolded {
                    let coverMinX = slotMinX(coverIndex)
                    let overlap = max(0, leadingEdge + pinned - coverMinX)
                    let progress = min(1, overlap / max(1, min(pinned, slotWidth(coverIndex))))
                    if progress > 0 {
                        result[coverIndex].coverEdge = .leading
                        result[coverIndex].overlapProgress = progress
                    }
                }
            } else {
                let pinned = max(24, width - trailingOverflow)
                result[index] = AccordionPresentation(
                    offsetX: trailingEdge - maxX,
                    pinnedWidth: pinned,
                    collapseProgress: min(1, trailingOverflow / width),
                    edge: .trailing,
                    stackDepth: trailingStackDepth(slotCount: slotCount)
                )
                // The left neighbour is the incoming cover.
                let coverIndex = index - 1
                if coverIndex >= 0, !result[coverIndex].isFolded {
                    let coverMaxX = slotMinX(coverIndex) + slotWidth(coverIndex)
                    let overlap = max(0, coverMaxX - (trailingEdge - pinned))
                    let progress = min(1, overlap / max(1, min(pinned, slotWidth(coverIndex))))
                    if progress > 0 {
                        result[coverIndex].coverEdge = .trailing
                        result[coverIndex].overlapProgress = progress
                    }
                }
            }
        }
        return result
    }

    /// Width of one Tab's slot; falls back to a nominal width when the host
    /// has not solved the array yet.
    private func slotWidth(_ index: Int) -> CGFloat {
        index < tabWidths.count ? tabWidths[index] : 120
    }

    /// Left edge of a Tab's slot in content coordinates: slots accumulate
    /// each Tab's own width plus the constant gap.
    private func contentMinX(_ index: Int) -> CGFloat {
        var x: CGFloat = 0
        for i in 0..<max(0, index) { x += slotWidth(i) + ShellTheme.tabSeparation }
        return x
    }

    /// Natural laid-out width of the whole strip.
    private var stripNaturalWidth: CGFloat {
        let count = viewModel.tabs.count
        guard count > 0 else { return 0 }
        var width: CGFloat = 0
        for i in 0..<count { width += slotWidth(i) }
        return width + CGFloat(count - 1) * ShellTheme.tabSeparation
    }

    /// How many Tabs currently overflow the leading end (all fold together).
    private func leadingStackDepth(slotCount: Int) -> Int {
        var depth = 0
        for index in 0..<slotCount {
            let minX = contentMinX(index) - contentOffsetX
            if minX < 2 { depth += 1 } else { break }
        }
        return max(0, depth - 1)
    }

    private func trailingStackDepth(slotCount: Int) -> Int {
        let stripWidth = tabAreaWidth
        var depth = 0
        for index in stride(from: slotCount - 1, through: 0, by: -1) {
            let maxX = contentMinX(index) - contentOffsetX + slotWidth(index)
            if maxX > stripWidth - 2 { depth += 1 } else { break }
        }
        return max(0, depth - 1)
    }

    /// Renders one Tab at full slot width, then applies its accordion state:
    /// the plate pins and narrows, the title fades out twice as fast, the
    /// covering neighbour fades in through a soft gradient head, and the
    /// pinned edge carries the layered contour strokes.
    @ViewBuilder
    private func renderedTabItem(index: Int, presentation: AccordionPresentation) -> some View {
        let tab = viewModel.tabs[index]
        let width = slotWidth(index)

        tabItemView(at: index, width: width)
            .opacity(presentation.isFolded ? presentation.titleOpacity : 1)
            .frame(width: presentation.pinnedWidth ?? width, alignment: presentation.edge == .leading ? .leading : .trailing)
            .offset(x: presentation.offsetX)
            .mask {
                // The covering neighbour's head: fully opaque until 70% of
                // the overlap, then the leading 30% fades — macOS's soft
                // cover instead of a hard clip.
                if presentation.coverEdge == .leading {
                    LinearGradient(
                        stops: [
                            .init(color: .white.opacity(0), location: 0),
                            .init(color: .white, location: 0.3),
                            .init(color: .white, location: 1),
                        ],
                        startPoint: .leading,
                        endPoint: .trailing
                    )
                } else if presentation.coverEdge == .trailing {
                    LinearGradient(
                        stops: [
                            .init(color: .white, location: 0),
                            .init(color: .white, location: 0.7),
                            .init(color: .white.opacity(0), location: 1),
                        ],
                        startPoint: .leading,
                        endPoint: .trailing
                    )
                } else {
                    Color.white
                }
            }
            .overlay {
                // The macOS edge-stack contour on the pinned Tab's inner
                // edge: one 1pt stroke per stacked Tab, offset toward the
                // strip's end, drawing over the neighbour plates.
                if presentation.isFolded, presentation.stackDepth > 0 {
                    let shape = RoundedRectangle(cornerRadius: ShellTheme.tabCornerRadius, style: .continuous)
                    Canvas { context, size in
                        for offset in shellAccordionStackOffsets(stackDepth: presentation.stackDepth) {
                            var rect = CGRect(origin: .zero, size: size)
                            rect.origin.x += presentation.edge == .leading ? offset : -offset
                            context.stroke(
                                shape.path(in: rect),
                                with: .color(ShellTheme.inactiveTabPlate.dynamic.opacity(0.9)),
                                lineWidth: 1
                            )
                        }
                    }
                    .allowsHitTesting(false)
                }
            }
            // The incoming cover draws above the pinned Tab (macOS rule);
            // flow Tabs sit below both.
            .zIndex(presentation.coverEdge != nil ? 3 : (presentation.isFolded ? 2 : 1))
            // Press-and-hold reordering, the same drag contract the overview
            // grid uses.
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

    // Left button + List of Middle Tabs
    private var tabListArea: some View {
        HStack(spacing: 0) {
            // The macOS strip: a true scroll view. Tabs keep full laid-out
            // slots and their own 4pt gaps; an overflowing Tab pins to the
            // viewport edge with a narrowing plate while its neighbour slides
            // over it through a soft gradient head — no hard clip mask.
            scrollDrivenStrip
        }
        .padding(.leading, viewModel.multipleWindowMode ? 0 : 65)
        .background(barColor)
    }

    /// Panel toggle plus the grouped controls, which sit flush right.
    private var trailingButtonsArea: some View {
        HStack(spacing: 0) {
            if stripNaturalWidth > tabAreaWidth {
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
            width: width ?? slotWidth(index),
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
