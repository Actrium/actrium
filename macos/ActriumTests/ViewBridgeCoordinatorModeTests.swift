import XCTest
@testable import Actrium

/// Renderer overview mode is derived from each tab's owning window: one
/// window's Focus/Overview toggle must not flip another window's guests
/// (a guest told it is in overview cancels e.g. active speech recognition).
@MainActor
final class ViewBridgeCoordinatorModeTests: XCTestCase {

    func testModeToggleAppliesOnlyToOwningWindowsTabs() {
        let manager = ViewBridgeCoordinatorManager()
        let windowA = BrowserViewModel(saveBrowserSession: { _, _ in })
        let windowB = BrowserViewModel(saveBrowserSession: { _, _ in })
        defer {
            windowA.invalidateRealmNavigationForWindowClose()
            windowB.invalidateRealmNavigationForWindowClose()
        }

        manager.bindToViewModel(windowA)
        manager.bindToViewModel(windowB)

        let tabA = windowA.tabs[0].id
        let tabB = windowB.tabs[0].id
        let coordinatorA = manager.coordinator(for: tabA)
        let coordinatorB = manager.coordinator(for: tabB)

        // Both windows start in Focus mode.
        XCTAssertFalse(coordinatorA.isOverviewMode)
        XCTAssertFalse(coordinatorB.isOverviewMode)

        // B switches to Overview: only B's guest may see the flag.
        windowB.actriumMode = .overview
        XCTAssertTrue(coordinatorB.isOverviewMode)
        XCTAssertFalse(coordinatorA.isOverviewMode)

        // A's own toggles stay independent of B's mode.
        windowA.actriumMode = .overview
        XCTAssertTrue(coordinatorA.isOverviewMode)
        XCTAssertTrue(coordinatorB.isOverviewMode)
        windowA.actriumMode = .focus(tabId: tabA)
        XCTAssertFalse(coordinatorA.isOverviewMode)
        XCTAssertTrue(coordinatorB.isOverviewMode)

        // A tab created in B starts in B's current (overview) mode.
        let newTabInB = Tab(
            title: "Start Page",
            systemTabType: .startPage,
            backgroundColor: AppColors.nativeTabBackgroundHex
        )
        windowB.tabs.append(newTabInB)
        XCTAssertTrue(manager.coordinator(for: newTabInB.id).isOverviewMode)

        // B returns to Focus, then closes: its coordinators are no longer
        // driven, and A's toggles must not revive them.
        windowB.actriumMode = .focus(tabId: tabB)
        XCTAssertFalse(coordinatorB.isOverviewMode)
        manager.unbind(from: windowB)
        windowA.actriumMode = .overview
        XCTAssertTrue(coordinatorA.isOverviewMode)
        XCTAssertFalse(coordinatorB.isOverviewMode)
    }
}
