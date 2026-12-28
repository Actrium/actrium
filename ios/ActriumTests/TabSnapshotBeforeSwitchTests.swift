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
}
