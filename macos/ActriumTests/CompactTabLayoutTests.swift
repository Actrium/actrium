import CoreFoundation
import CoreGraphics
import Foundation
import SwiftUI
import Testing
@testable import Actrium

struct CompactTabLayoutTests {
    @Test @MainActor func clickingAddressTextEditsInsteadOfTriggeringAnAction() throws {
        var edits = 0
        var actions = 0
        let buttons = TabAddressActions(
            isBookmarked: false, canBookmark: true,
            reload: { actions += 1 }, bookmark: { actions += 1 },
            share: { actions += 1 }, close: { actions += 1 }
        )
        let field = TabAddressField(addressText: "example.com", actions: buttons, edit: { edits += 1 })
        for width: CGFloat in [71, 72, 82, 92, 112, 139, 140, 160] {
            let frame = NSRect(x: -3000, y: -3000, width: width, height: 32)
            let window = NSWindow(contentRect: frame, styleMask: .borderless, backing: .buffered, defer: false)
            let host = NSHostingView(rootView: field.frame(width: width, height: 32))
            window.contentView = host
            window.orderFrontRegardless()
            defer { window.orderOut(nil) }
            host.layoutSubtreeIfNeeded()
            let previousActions = actions
            for x in [5, 22, 42] {
                let previous = edits
                try click(window, at: x)
                #expect(edits == previous + 1, "Field width \(width), x \(x)")
                #expect(actions == previousActions)
            }
            if width >= 140 {
                try click(window, at: Int(width) - 84)
                #expect(actions == previousActions + 1)
            }
        }
    }

    @MainActor private func click(_ window: NSWindow, at x: Int) throws {
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            let event = try #require(NSEvent.mouseEvent(
                with: type, location: NSPoint(x: x, y: 16), modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                context: nil, eventNumber: x, clickCount: 1, pressure: 1
            ))
            window.sendEvent(event)
        }
    }

    @Test @MainActor func addressActionsFitBesideTheExpandedBadge() {
        let actions = TabAddressActions(
            isBookmarked: false, canBookmark: true,
            reload: {}, bookmark: {}, share: {}, close: {}
        )
        let host = NSHostingController(rootView: actions)
        for state: TabSecurityState in [.trusted, .fair, .warning, .danger, .unknown, .unavailable] {
            let icon = TabIdentityIcon(
                tab: Tab(title: "App", unifiedScript: "guest"), isCurrent: true, isExpanded: true, isLoading: false,
                fallbackSymbol: "globe", securityState: state
            )
            let identityWidth = NSHostingView(rootView: icon).fittingSize.width
            if state == .unknown {
                #expect(identityWidth == 16)
            } else {
                #expect(identityWidth > 16 + CompactToolbarLayout.badgeSpacing + CompactToolbarLayout.inactiveBadgeWidth)
            }
            // Navigation, outer padding and divider take 74 pt. Keep the 7 pt gap and 44 pt for editing.
            let available = CompactToolbarLayout.activeTabCompressedMinWidth - 74 - identityWidth - 7 - 44
            let width = host.sizeThatFits(in: CGSize(width: available, height: 32)).width
            #expect(width <= available)
            #expect(width == 24)
        }
        #expect(host.sizeThatFits(in: CGSize(width: 96, height: 32)).width == 96)
        let withoutShare = TabAddressActions(
            isBookmarked: false, canBookmark: false,
            reload: {}, bookmark: {}, share: nil, close: {}
        )
        let compactHost = NSHostingController(rootView: withoutShare)
        #expect(compactHost.sizeThatFits(in: CGSize(width: 72, height: 32)).width == 72)
        #expect(compactHost.sizeThatFits(in: CGSize(width: 71, height: 32)).width == 24)
    }

    @Test @MainActor func onlyGuestTabsShowAddressSecurity() {
        var tab = Tab(title: "New Tab", systemTabType: .startPage)
        func width(expanded: Bool, assurance: TabSecurityState? = nil) -> CGFloat {
            let icon = TabIdentityIcon(
                tab: tab, isCurrent: expanded, isExpanded: expanded, isLoading: false,
                fallbackSymbol: "house", securityState: tab.securityBadgeState(assurance: assurance)
            )
            return NSHostingView(rootView: icon).fittingSize.width
        }
        for expanded in [true, false] {
            #expect(width(expanded: expanded) == 16)
        }
        for address in ["http://example.com", "https://example.com"] {
            tab.url = URL(string: address)
            tab.securityState = .trusted
            #expect(width(expanded: true) == 16)
            #expect(width(expanded: false) == 16)
        }
        tab.url = SystemTabType.startPage.aboutURL
        #expect(width(expanded: true) == 16)
        tab.systemTabType = .history
        tab.url = SystemTabType.history.aboutURL
        #expect(width(expanded: true) == 16)
        #expect(width(expanded: false) == 16)
        tab.systemTabType = nil
        tab.url = URL(string: "actr://realm.example/app")
        tab.actrOpenFailure = .downloadFailed
        #expect(width(expanded: true) == 16)
        tab.actrOpenFailure = nil
        tab.unifiedScript = "guest"
        #expect(width(expanded: true) == 16)
        #expect(width(expanded: true, assurance: .trusted) > 16)
    }

    @Test @MainActor func foldedCurrentTabUsesCompactBadgeEvenWhileLoading() {
        let icon = TabIdentityIcon(
            tab: Tab(title: "App", unifiedScript: "guest"), isCurrent: true, isExpanded: false, isLoading: true,
            fallbackSymbol: "globe", securityState: .fair
        )
        let width = NSHostingView(rootView: icon).fittingSize.width
        #expect(width == 16 + CompactToolbarLayout.badgeSpacing + CompactToolbarLayout.inactiveBadgeWidth)
    }

    @Test func hoveringTheBadgeKeepsAddressActionsOffTheBadge() {
        #expect(!CompactToolbarLayout.showsAddressActions(tabHovered: true, badgeHovered: true, panelOpen: false))
        #expect(!CompactToolbarLayout.showsAddressActions(tabHovered: true, badgeHovered: true, panelOpen: true))
        #expect(CompactToolbarLayout.showsAddressActions(tabHovered: true, badgeHovered: false, panelOpen: false))
        #expect(CompactToolbarLayout.showsAddressActions(tabHovered: false, badgeHovered: false, panelOpen: true))
    }

    @Test func inactiveTabReservesTitleSpaceWithAndWithoutACapsule() {
        for hasBadge in [true, false] {
            let widths = CompactToolbarLayout.inactiveTabWidths(titleWidth: 100, hasBadge: hasBadge)
            let chrome: CGFloat = 20 + 16 + 7 + (hasBadge ? 5 + 17 : 0)
            #expect(widths.preferred >= 100 + chrome)
            #expect(widths.minimum - chrome == 25)
            #expect(widths.minimum <= widths.preferred)
            if !hasBadge { #expect(widths.preferred == 146) }
        }
        let short = CompactToolbarLayout.inactiveTabWidths(titleWidth: 1, hasBadge: true)
        #expect(short.preferred >= short.minimum)
        let long = CompactToolbarLayout.inactiveTabWidths(titleWidth: 400, hasBadge: true)
        #expect(long.preferred == CompactToolbarLayout.inactiveTabMaxWidth)
    }

    @Test func tabStripCannotBecomeAWindowDragRegion() {
        let frames = compactToolbarInteractionFrames(
            in: CGRect(x: 0, y: 0, width: 1200, height: 45),
            isFullScreen: false,
            tabStripWidth: 640
        )
        #expect(frames.tabStrip.minX == 94)
        #expect(frames.containsInteractivePoint(CGPoint(x: 300, y: 6)))
        #expect(frames.containsInteractivePoint(CGPoint(x: 300, y: 40)))
        #expect(!frames.containsInteractivePoint(CGPoint(x: 300, y: 2)))
        #expect(!frames.containsInteractivePoint(CGPoint(x: 900, y: 22)))
    }

    @Test func headerButtonsKeepTheirOrderAndReserveSpaceInANarrowWindow() throws {
        let frames = compactToolbarInteractionFrames(
            in: CGRect(x: 0, y: 0, width: 640, height: 45),
            isFullScreen: false,
            tabStripWidth: 640
        )
        let newTab = try #require(frames.buttons[.newTab])
        let overview = try #require(frames.buttons[.overview])

        // History and Bookmarks are library pages now; their header entries
        // must not own a hit area.
        #expect(frames.buttons[.history] == nil)
        #expect(frames.buttons[.bookmarks] == nil)

        #expect(frames.tabStrip.maxX < newTab.minX)
        #expect(newTab.maxX < overview.minX)
        #expect(overview.minX - newTab.maxX == CompactToolbarLayout.itemSpacing)
        for frame in [newTab, overview] {
            #expect(frames.containsInteractivePoint(CGPoint(x: frame.midX, y: frame.midY)))
            #expect(!frames.containsInteractivePoint(CGPoint(x: frame.midX, y: 2)))
        }
        #expect(!frames.containsInteractivePoint(
            CGPoint(x: (newTab.maxX + overview.minX) / 2, y: newTab.midY)
        ))
    }

    @Test @MainActor func headerActionsCreateOrRefocusTheMatchingSystemTab() {
        let viewModel = BrowserViewModel(saveBrowserSession: { _, _ in })
        for type: SystemTabType in [.history, .bookmarks] {
            let first = viewModel.openSystemTab(type)
            _ = viewModel.addNewTab(focusAddressBar: false)
            viewModel.requestAddressBarFocus()
            let tabIDs = viewModel.tabs.map(\.id)
            let selected = viewModel.openSystemTab(type)

            #expect(selected.id == first.id)
            #expect(viewModel.tabs.map(\.id) == tabIDs)
            #expect(viewModel.currentTab?.url == type.aboutURL)
            #expect(viewModel.currentTabId == first.id)
            #expect(viewModel.actriumMode == .focus(tabId: first.id))
            #expect(!viewModel.shouldAutoFocusAddressBar)
        }
    }

    @Test func draggedTabUsesNearestLegalLandingSlot() {
        let candidates = [
            ToolbarTabChromeInsertionCandidate(preRemovalIndex: 0, idealOriginXs: [2]),
            ToolbarTabChromeInsertionCandidate(preRemovalIndex: 2, idealOriginXs: [424]),
        ]
        #expect(toolbarTabChromeInsertionIndex(
            draggedOriginX: 213,
            sourceIndex: 0,
            candidates: candidates
        ) == 0)
        #expect(toolbarTabChromeInsertionIndex(
            draggedOriginX: 214,
            sourceIndex: 0,
            candidates: candidates
        ) == 1)
    }

    @Test func draggedTabKeepsEarlierSlotOnExactTie() {
        let candidates = [
            ToolbarTabChromeInsertionCandidate(preRemovalIndex: 0, idealOriginXs: [48]),
            ToolbarTabChromeInsertionCandidate(preRemovalIndex: 2, idealOriginXs: [50]),
        ]
        #expect(toolbarTabChromeInsertionIndex(
            draggedOriginX: 49,
            sourceIndex: 1,
            candidates: candidates
        ) == 0)
    }

    @Test func edgeGroupsExposeOutsideUngroupSlots() {
        let group = UUID()
        let leading = [group, group, nil] as [UUID?]
        let trailing = [nil, group, group] as [UUID?]
        let middle = [nil, group, nil] as [UUID?]

        #expect(toolbarEdgeUngroupInsertionIndex(
            pointerX: 6,
            viewportWidth: 300,
            sourceGroupID: group,
            tabGroupIDs: leading
        ) == 0)
        #expect(toolbarEdgeUngroupInsertionIndex(
            pointerX: 294,
            viewportWidth: 300,
            sourceGroupID: group,
            tabGroupIDs: trailing
        ) == 2)
        #expect(toolbarEdgeUngroupInsertionIndex(
            pointerX: 24,
            viewportWidth: 300,
            sourceGroupID: group,
            tabGroupIDs: leading
        ) == nil)
        #expect(toolbarEdgeUngroupInsertionIndex(
            pointerX: 300,
            viewportWidth: 300,
            sourceGroupID: group,
            tabGroupIDs: middle
        ) == nil)
    }

    @Test func edgeUngroupZoneOutranksTheGroupUnderThePointer() {
        let group = UUID()
        // An expanded leading group painted from the strip's content inset
        // (3 pt) reaches into the 8 pt ungroup zone.
        let frames = [group: CGRect(x: 3, y: 0, width: 200, height: 32)]
        let tabGroupIDs = [group, group, nil] as [UUID?]

        // Inside the overlap a release ungroups, so the group must not be
        // highlighted even though its frame covers the pointer.
        #expect(toolbarDropTargetGroupID(
            pointerX: 5,
            viewportWidth: 400,
            sourceGroupID: group,
            tabGroupIDs: tabGroupIDs,
            groupFrames: frames,
            expandedGroupIDs: [group]
        ) == nil)

        // Past the zone the same group is the drop target.
        #expect(toolbarDropTargetGroupID(
            pointerX: 40,
            viewportWidth: 400,
            sourceGroupID: group,
            tabGroupIDs: tabGroupIDs,
            groupFrames: frames,
            expandedGroupIDs: [group]
        ) == group)
    }

    @Test func trailingEdgeUngroupsBeforeHighlightingTheGroup() {
        let group = UUID()
        let frames = [group: CGRect(x: 200, y: 0, width: 197, height: 32)]
        let tabGroupIDs = [nil, group, group] as [UUID?]

        #expect(toolbarDropTargetGroupID(
            pointerX: 395,
            viewportWidth: 400,
            sourceGroupID: group,
            tabGroupIDs: tabGroupIDs,
            groupFrames: frames,
            expandedGroupIDs: [group]
        ) == nil)
        #expect(toolbarDropTargetGroupID(
            pointerX: 300,
            viewportWidth: 400,
            sourceGroupID: group,
            tabGroupIDs: tabGroupIDs,
            groupFrames: frames,
            expandedGroupIDs: [group]
        ) == group)
    }

    @Test func onlyExpandedGroupsOwnThePointer() {
        let group = UUID()
        let other = UUID()
        let frames = [group: CGRect(x: 3, y: 0, width: 60, height: 32)]

        // A collapsed group owns a header frame but never accepts a Tab.
        #expect(toolbarDropTargetGroupID(
            pointerX: 40,
            viewportWidth: 400,
            sourceGroupID: nil,
            tabGroupIDs: [nil, nil],
            groupFrames: frames,
            expandedGroupIDs: []
        ) == nil)

        // The ungroup slot only releases a Tab that belongs to the group at
        // that end, so another Tab dragged into the same zone still joins the
        // group painted under the pointer.
        #expect(toolbarDropTargetGroupID(
            pointerX: 5,
            viewportWidth: 400,
            sourceGroupID: other,
            tabGroupIDs: [group, group, other],
            groupFrames: frames,
            expandedGroupIDs: [group, other]
        ) == group)
    }

    @Test func groupBoundaryReorderWaitsForPointerTravel() {
        #expect(toolbarDragCanReorder(pointerX: 100, lastReorderPointerX: nil))
        #expect(!toolbarDragCanReorder(pointerX: 100, lastReorderPointerX: 100))
        #expect(!toolbarDragCanReorder(pointerX: 105, lastReorderPointerX: 100))
        #expect(toolbarDragCanReorder(pointerX: 106, lastReorderPointerX: 100))
        #expect(toolbarDragCanReorder(pointerX: 94, lastReorderPointerX: 100))
    }

    @Test func addressEditingOwnsPointerUntilItEnds() {
        let rejected = toolbarTabInteractionTransition(
            phase: .addressEditing,
            input: .beginDrag
        )
        #expect(!rejected.accepted)
        #expect(rejected.phase == .addressEditing)
        #expect(!rejected.permitsTabDrag)

        let ended = toolbarTabInteractionTransition(
            phase: .addressEditing,
            input: .endAddressEditing
        )
        #expect(ended.accepted)
        #expect(ended.phase == .active)
    }

    @Test @MainActor func dragPresentationHasOnlyOneActiveTab() {
        let draggedTab = UUID()
        let currentTab = UUID()
        let interaction = ToolbarTabInteractionCoordinator()

        #expect(interaction.beginDrag(tabID: draggedTab, activeTabID: draggedTab))
        #expect(interaction.phase(for: draggedTab, activeTabID: currentTab) == .draggingInactive)
        #expect(interaction.phase(for: currentTab, activeTabID: currentTab) == .active)

        interaction.pointerSequenceEnded(activeTabID: currentTab)
        #expect(!interaction.isDragging)
        #expect(interaction.phase(for: draggedTab, activeTabID: currentTab) == .inactive)
    }

    @Test func contentFocusRevealsOnlyClippedActiveTabs() {
        #expect(toolbarTabRevealAlignment(
            tabFrame: CGRect(x: 24, y: 2, width: 180, height: 32),
            viewportWidth: 300
        ) == nil)
        #expect(toolbarTabRevealAlignment(
            tabFrame: CGRect(x: -24, y: 2, width: 180, height: 32),
            viewportWidth: 300
        ) == .leading)
        #expect(toolbarTabRevealAlignment(
            tabFrame: CGRect(x: 180, y: 2, width: 180, height: 32),
            viewportWidth: 300
        ) == .trailing)
    }

    @Test func widthsCompressBeforeTabsOverflow() {
        let active = UUID()
        let inactive = UUID()
        let inputs = [
            ToolbarAdaptiveTabWidthInput(id: active, preferredWidth: 200, minimumWidth: 100),
            ToolbarAdaptiveTabWidthInput(id: inactive, preferredWidth: 100, minimumWidth: 50),
        ]

        let compressed = toolbarAdaptiveTabWidths(inputs: inputs, availableWidth: 240)
        #expect(compressed[active] == 160)
        #expect(compressed[inactive] == 80)

        let overflowing = toolbarAdaptiveTabWidths(inputs: inputs, availableWidth: 100)
        #expect(overflowing[active] == 100)
        #expect(overflowing[inactive] == 50)
    }

    @Test func onlyNearestTabPinsAtEachEdge() {
        let hidden = UUID()
        let edge = UUID()
        let cover = UUID()
        let presentations = toolbarAccordionTabPresentations(
            inputs: [
                .init(id: hidden, frame: CGRect(x: -138, y: 0, width: 68, height: 32)),
                .init(id: edge, frame: CGRect(x: -20, y: 0, width: 68, height: 32)),
                .init(id: cover, frame: CGRect(x: 50, y: 0, width: 68, height: 32)),
            ],
            viewportWidth: 300
        )

        #expect(presentations[hidden] == .identity)
        #expect(presentations[edge]?.edge == .leading)
        #expect(presentations[edge]?.stackDepth == 2)
        #expect(presentations[edge]?.stackingZIndex == -10)
        #expect(presentations[cover]?.coverEdge == .leading)
        #expect(presentations[cover]?.stackingZIndex == 10)
    }

    @Test func foldedTabUnfoldsWithoutAJump() {
        let pinned = toolbarAccordionTabPresentation(
            tabFrame: CGRect(x: 1, y: 0, width: 68, height: 32),
            viewportWidth: 300
        )
        let almostOpen = toolbarAccordionTabPresentation(
            tabFrame: CGRect(x: 1.9, y: 0, width: 68, height: 32),
            viewportWidth: 300
        )
        let open = toolbarAccordionTabPresentation(
            tabFrame: CGRect(x: 2, y: 0, width: 68, height: 32),
            viewportWidth: 300
        )

        #expect(pinned.offsetX > almostOpen.offsetX)
        #expect(almostOpen.offsetX < 0.13)
        #expect(open.offsetX == 0)
    }

    @Test func stackContourDensityStaysBounded() {
        #expect(toolbarAccordionStackOffsets(stackDepth: 3) == [1, 2, 3])
        let deep = toolbarAccordionStackOffsets(stackDepth: 100)
        #expect(deep.count == 32)
        #expect(deep.last == 5)
    }
}
