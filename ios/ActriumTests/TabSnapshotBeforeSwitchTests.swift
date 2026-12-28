import XCTest
@testable import Actrium

@MainActor
final class TabSnapshotBeforeSwitchTests: XCTestCase {
    private func makeViewModelWithRealmTab() -> (BrowserViewModel, Tab) {
        let vm = BrowserViewModel()
        let realmTab = Tab(
            id: UUID(),
            title: "Realm App",
            url: URL(string: "actr://example.org/app-123")
        )
        vm.tabs = [realmTab]
        vm.currentTabId = realmTab.id
        return (vm, realmTab)
    }

    func testOpenDiscoveryCapturesSourceRealmTabBeforeAddingNewDiscoveryTab() {
        let (vm, realmTab) = makeViewModelWithRealmTab()
        var captured: [(tabId: UUID, activeTabIdAtCapture: UUID?)] = []
        vm.captureTabSnapshotOverride = { tabId in
            captured.append((tabId: tabId, activeTabIdAtCapture: vm.currentTabId))
            return true
        }

        vm.openDiscovery(for: realmTab.id)

        XCTAssertEqual(captured.count, 1)
        XCTAssertEqual(captured.first?.tabId, realmTab.id)
        XCTAssertEqual(captured.first?.activeTabIdAtCapture, realmTab.id)
        XCTAssertNotEqual(vm.currentTabId, realmTab.id)
        XCTAssertEqual(vm.currentTab?.systemTabType, .actrDiscovery)
    }

    func testOpenDiscoveryCapturesSourceRealmTabBeforeSwitchingToExistingDiscoveryTab() {
        let (vm, realmTab) = makeViewModelWithRealmTab()
        let existingDiscovery = Tab(
            id: UUID(),
            title: SystemTabType.actrDiscovery.title,
            url: SystemTabType.actrDiscovery.aboutURL,
            systemTabType: .actrDiscovery,
            groupId: realmTab.groupId
        )
        vm.tabs.append(existingDiscovery)

        var captured: [(tabId: UUID, activeTabIdAtCapture: UUID?)] = []
        vm.captureTabSnapshotOverride = { tabId in
            captured.append((tabId: tabId, activeTabIdAtCapture: vm.currentTabId))
            return true
        }

        vm.openDiscovery(for: realmTab.id)

        XCTAssertEqual(captured.count, 1)
        XCTAssertEqual(captured.first?.tabId, realmTab.id)
        XCTAssertEqual(captured.first?.activeTabIdAtCapture, realmTab.id)
        XCTAssertEqual(vm.currentTabId, existingDiscovery.id)
    }

    func testSwitchToSameTabDoesNotRedundantlyCaptureSnapshot() {
        let (vm, realmTab) = makeViewModelWithRealmTab()
        var captureCount = 0
        vm.captureTabSnapshotOverride = { _ in
            captureCount += 1
            return true
        }

        vm.switchToTab(id: realmTab.id)

        XCTAssertEqual(captureCount, 0)
    }

    func testAdoptUniversalLinkTabCapturesActiveRealmTabBeforeSwitching() {
        let (vm, realmTab) = makeViewModelWithRealmTab()
        var captured: [(tabId: UUID, activeTabIdAtCapture: UUID?)] = []
        vm.captureTabSnapshotOverride = { tabId in
            captured.append((tabId: tabId, activeTabIdAtCapture: vm.currentTabId))
            return true
        }

        let linkedTab = Tab(id: UUID(), title: "Linked App", appId: "app-456")
        vm.adoptUniversalLinkTab(linkedTab)

        XCTAssertEqual(captured.count, 1)
        XCTAssertEqual(captured.first?.tabId, realmTab.id)
        XCTAssertEqual(captured.first?.activeTabIdAtCapture, realmTab.id)
        XCTAssertEqual(vm.currentTabId, linkedTab.id)
    }

    func testCaptureTabSnapshotGuardPreservesExistingSnapshotWhenViewIsDetached() {
        let (vm, realmTab) = makeViewModelWithRealmTab()
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 10, height: 10))
        let existingSnapshot = renderer.image { ctx in
            UIColor.systemGreen.setFill()
            ctx.fill(CGRect(x: 0, y: 0, width: 10, height: 10))
        }
        vm.tabSnapshots[realmTab.id] = existingSnapshot

        // Exercise the real production guard (no captureTabSnapshotOverride):
        // without a window-attached view, captureTabSnapshot must return false
        // and leave the existing snapshot intact.
        XCTAssertFalse(vm.captureTabSnapshot(for: realmTab.id))
        XCTAssertTrue(vm.tabSnapshots[realmTab.id] === existingSnapshot)
    }
}
