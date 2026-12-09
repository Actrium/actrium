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

    /// Background colour of the navigation bar — the shared chrome plate.
    private let barColor: Color = ShellTheme.chromePlate.dynamic

    /// Record the last label number to judge whether the label is new
    @State private var previousTabCount: Int = 0

    // Calculate whether scrolling is required
    private var needsScrolling: Bool {
        let tabAreaWidth = availableWidth - Self.trailingControlsWidth // panel toggle + control capsule
        let tabWidth = calculateTabWidth()
        let totalTabsWidth = CGFloat(viewModel.tabs.count) * (tabWidth + 2) // Every one. tab Add Spacing
        return totalTabsWidth > tabAreaWidth
    }

    /// Select tab Yes. tabs Index in List
    private var selectedTabIndex: Int? {
        guard let currentId = viewModel.currentTabId else { return nil }
        return viewModel.tabs.firstIndex(where: { $0.id == currentId })
    }

    /// Select tab Left Edge relative to Navigator Start x Coordinates
    private var selectedTabLeftX: CGFloat? {
        guard let index = selectedTabIndex else { return nil }
        let tabWidth = calculateTabWidth()
        // index * (tabWidth + 2) + 1(padding) + 19(leading)
        return CGFloat(index) * (tabWidth + 2) + 1 + 19
    }

    var body: some View {
        ZStack(alignment: .trailing) {
            tabListArea
            trailingButtonsArea
        }
        .frame(height: tabHeight)
    }

    /// Secure Access tabWidth
    private var calculateTabWidthSafe: CGFloat? {
        let width = calculateTabWidth()
        return width > 0 ? width : nil
    }

    // Left button + List of Middle Tabs
    private var tabListArea: some View {
        HStack(spacing: 0) {
            // Middle: Tab List. The new-tab and view-switch controls live in
            // the trailing capsule instead of flanking the strip.
            if needsScrolling {
                scrollingTabs
            } else {
                staticTabsWithAddButton
            }
        }
        .padding(.leading, viewModel.multipleWindowMode ? 0 : 65)
        .background(barColor)
    }

    private var scrollingTabs: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                ZStack(alignment: .topLeading) {
                    HStack(spacing: 0) {
                        Color.clear.frame(width: 19)
                        tabsContent
                        Color.clear.frame(width: 120)
                            .id("trailingSpacer")
                    }
                    // Select tab Two counter-arranged shades at the bottom. tab Upper)
                    if let leftX = selectedTabLeftX, let tabWidth = calculateTabWidthSafe, let currentTabId = viewModel.currentTabId {
                        let cornerSize: CGFloat = 19
                        let cornerColor: Color = ShellTheme.chromePlate.dynamic
                        // Bottom Left Reverse: Right Side Alignment Selected tab Left edge, bottom alignment to bottom of the navigation bar
                        BottomLeftInverseCorner(radius: cornerSize, color: cornerColor)
                            .frame(width: cornerSize, height: cornerSize)
                            .offset(x: leftX - cornerSize, y: tabHeight + TabItemView.straddleDepth - cornerSize)
                            .id("leftCorner_\(currentTabId)")
                            .transition(.asymmetric(
                                insertion: .move(edge: .bottom).combined(with: .opacity),
                                removal: .identity
                            ))

                        // Bottom-Right Reverse Angle: Left-Light Alignment Selection tab Right edge, bottom alignment to the bottom of the navigation bar.
                        BottomRightInverseCorner(radius: cornerSize, color: cornerColor)
                            .frame(width: cornerSize, height: cornerSize)
                            .offset(x: leftX + tabWidth, y: tabHeight + TabItemView.straddleDepth - cornerSize)
                            .id("rightCorner_\(currentTabId)")
                            .transition(.asymmetric(
                                insertion: .move(edge: .bottom).combined(with: .opacity),
                                removal: .identity
                            ))
                    }
                }
            }
            .frame(maxWidth: .infinity)
            .background(barColor)
            .onChange(of: viewModel.currentTabId) { _, newTabId in
                let isTabAdded = viewModel.tabs.count > previousTabCount
                previousTabCount = viewModel.tabs.count
                guard newTabId != nil, isTabAdded else { return }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) {
                    withAnimation {
                        proxy.scrollTo("trailingSpacer", anchor: .trailing)
                    }
                }
            }
            .onAppear {
                previousTabCount = viewModel.tabs.count
            }
        }
    }

    private var staticTabsWithAddButton: some View {
        ZStack(alignment: .topLeading) {
            HStack(spacing: 0) {
                Color.clear.frame(width: 19)
                tabsContent
                Spacer()
            }

            // Select tab Two counter-arranged shades at the bottom. tab Upper)
            if let leftX = selectedTabLeftX, let tabWidth = calculateTabWidthSafe, let currentTabId = viewModel.currentTabId {
                let cornerSize: CGFloat = 19
                let cornerColor: Color = ShellTheme.chromePlate.dynamic
                // Bottom Left Reverse
                BottomLeftInverseCorner(radius: cornerSize, color: cornerColor)
                    .frame(width: cornerSize, height: cornerSize)
                    .offset(x: leftX - cornerSize, y: tabHeight + TabItemView.straddleDepth - cornerSize)
                    .id("leftCorner_\(currentTabId)")
                    .transition(.asymmetric(
                        insertion: .move(edge: .bottom).combined(with: .opacity),
                        removal: .identity
                    ))

                // Bottom-Right Reverse
                BottomRightInverseCorner(radius: cornerSize, color: cornerColor)
                    .frame(width: cornerSize, height: cornerSize)
                    .offset(x: leftX + tabWidth, y: tabHeight + TabItemView.straddleDepth - cornerSize)
                    .id("rightCorner_\(currentTabId)")
                    .transition(.asymmetric(
                        insertion: .move(edge: .bottom).combined(with: .opacity),
                        removal: .identity
                    ))
            }
        }
        .frame(maxWidth: .infinity)
    }

    /// Panel toggle plus the grouped controls, which sit flush right.
    private var trailingButtonsArea: some View {
        HStack(spacing: 0) {
            if needsScrolling {
                scrollFadeGradient
            }
            leftPanelToggleButton
            trailingControlCapsule
        }
    }

    /// New tab and view switch share one glass capsule at the far right of the
    /// bar, matching the macOS strip's grouped affordances.
    private var trailingControlCapsule: some View {
        HStack(spacing: 0) {
            newTabButton
            viewSwitchButton
        }
        .padding(.horizontal, 4)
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
                .font(.system(size: 14, weight: .medium))
                .foregroundColor(ShellTheme.label.dynamic)
                .frame(width: 32, height: 32)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("New Tab")
    }

    private var viewSwitchButton: some View {
        Button(action: onBackToOverview) {
            Image(systemName: "rectangle.grid.2x2.fill")
                .font(.system(size: 14, weight: .medium))
                .foregroundColor(ShellTheme.label.dynamic)
                .frame(width: 32, height: 32)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Tab Overview")
    }

    /// Width the trailing controls occupy, so the strip knows its budget.
    private static let trailingControlsWidth: CGFloat = 44 + 76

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

    private var leftPanelToggleButton: some View {
        Button(action: {
            viewModel.toggleLeftPanelForCurrentTab()
        }) {
            Image(systemName: "line.3.horizontal")
                .font(.system(size: 16))
                .foregroundColor(.black)
                .frame(width: 44, height: tabHeight)
        }
        .buttonStyle(.plain)
        .background(barColor)
    }

    // Tab Contents
    @ViewBuilder
    private var tabsContent: some View {
        ForEach(Array(viewModel.tabs.enumerated()), id: \.element.id) { index, tab in
            TabItemView(
                tab: viewModel.tabs[index],
                isActive: viewModel.tabs[index].id == viewModel.currentTabId,
                isHovered: viewModel.tabs[index].id == hoveredTabId,
                width: calculateTabWidth(),
                tabHeight: tabHeight,
                tabsCount: viewModel.tabs.count,
                onSelect: {
                    viewModel.switchToTab(id: viewModel.tabs[index].id)
                },
                onClose: {
                    viewModel.closeTab(id: viewModel.tabs[index].id)
                },
                onToggleBookmark: {
                    let newBookmarkStatus = !viewModel.tabs[index].isBookmarked
                    viewModel.tabs[index].isBookmarked = newBookmarkStatus
                    viewModel.scheduleSaveTabs()
                    NotificationCenter.default.post(
                        name: .tabBookmarkChangedFromNative,
                        object: nil,
                        userInfo: viewModel.tabs[index].runtimeBookmarkChangedUserInfo(
                            isBookmarked: newBookmarkStatus
                        )
                    )
                },
                onCloseOtherTabs: {
                    viewModel.closeOtherTabs(keepTabId: viewModel.tabs[index].id)
                }
            )
            .onHover { hovering in
                hoveredTabId = hovering ? viewModel.tabs[index].id : nil
            }
            .transition(.move(edge: .bottom).combined(with: .opacity))
            

        }
    }
}

/// Single Tab Item View
struct TabItemView: View {
    /// How far the active plate descends past the bar's bottom edge.
    static let straddleDepth: CGFloat = 4
    let tab: Tab
    let isActive: Bool
    let isHovered: Bool
    let width: CGFloat
    let tabHeight: CGFloat
    let tabsCount: Int
    let onSelect: () -> Void
    let onClose: () -> Void
    let onToggleBookmark: () -> Void
    let onCloseOtherTabs: () -> Void

    var body: some View {
        tabContent
            .padding(.horizontal, 12)
            // The active plate runs past the bar's bottom edge so the tab
            // reads as straddling the chrome; both states are fully rounded,
            // the way the macOS strip draws them.
            .frame(width: width, height: tabHeight + (isActive ? Self.straddleDepth : 0))
            .background(
                RoundedRectangle(cornerRadius: ShellTheme.tabCornerRadius, style: .continuous)
                    .fill(isActive ? ShellTheme.activeTabPlate.dynamic : ShellTheme.inactiveTabPlate.dynamic)
            )
            .contentShape(Rectangle())
            .onTapGesture {
                onSelect()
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
            .padding(.horizontal, 1)
            .padding(.bottom, 0)
    }

    private var tabContent: some View {
        HStack(spacing: 8) {
            Text(tab.title.isEmpty ? TM.active.blackTab() : (tab.status == .dead ? "\(tab.title)(\(TM.tabStatus.serverClosed()))" : tab.title))
                .font(.system(size: 13))
                .foregroundColor(isActive ? ShellTheme.label.dynamic : ShellTheme.secondaryLabel.dynamic)
                .lineLimit(1)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .leading)

            Button(action: onClose) {
                Image(systemName: "xmark")
                    .font(.system(size: 12))
                    .foregroundColor(isActive ? ShellTheme.label.dynamic : ShellTheme.secondaryLabel.dynamic)
            }
            .buttonStyle(.plain)
        }
    }
}

/// Bottom Left Reverse Angle Mask: Fill the background colour of the navigation bar and cover the selection tab Bottom Left
/// Path Match SVG: M0 19 C9.46 16.85 16.85 9.46 19 0 V19 H0
struct BottomLeftInverseCorner: View {
    let radius: CGFloat
    let color: Color

    var body: some View {
        Canvas { context, size in
            let w = size.width
            let h = size.height
            let path = Path { p in
                p.move(to: CGPoint(x: 0, y: h))
                p.addCurve(
                    to: CGPoint(x: w, y: 0),
                    control1: CGPoint(x: w * 0.498, y: h * 0.887),
                    control2: CGPoint(x: w * 0.887, y: h * 0.498)
                )
                p.addLine(to: CGPoint(x: w, y: h))
                p.closeSubpath()
            }
            context.fill(path, with: .color(color))
        }
    }
}

/// Bottom right back-angle mask: fill the background colour of the navigation bar and cover the selection tab Bottom Right
/// Path Match SVG: M19 19 C9.54 16.85 2.15 9.46 0 0 V19 H19
struct BottomRightInverseCorner: View {
    let radius: CGFloat
    let color: Color

    var body: some View {
        Canvas { context, size in
            let w = size.width
            let h = size.height
            let path = Path { p in
                p.move(to: CGPoint(x: w, y: h))
                p.addCurve(
                    to: CGPoint(x: 0, y: 0),
                    control1: CGPoint(x: w * 0.502, y: h * 0.887),
                    control2: CGPoint(x: w * 0.113, y: h * 0.498)
                )
                p.addLine(to: CGPoint(x: 0, y: h))
                p.closeSubpath()
            }
            context.fill(path, with: .color(color))
        }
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
