import XCTest
@testable import Actrium

final class RuntimeViewStateTests: XCTestCase {
    func testPersistedTabDecodesLegacySessionWithoutScrollOffsets() throws {
        let id = UUID()
        let json = """
        [{
          "id": "\(id.uuidString)",
          "title": "Legacy tab",
          "hasUnreadMessage": false,
          "isBookmarked": false,
          "status": "unknown"
        }]
        """

        let tabs = try JSONDecoder().decode([PersistedTab].self, from: Data(json.utf8))

        XCTAssertEqual(tabs.count, 1)
        XCTAssertEqual(tabs[0].id, id)
        XCTAssertNil(tabs[0].scrollOffsets)
    }

    func testPersistedTabRoundTripsScrollOffsets() throws {
        let offsets = ["scroll:main": TabScrollOffset(x: 4, y: 180)]
        let tab = Tab(title: "Recovered tab", scrollOffsets: offsets)

        let data = try JSONEncoder().encode(PersistedTab(from: tab))
        let decoded = try JSONDecoder().decode(PersistedTab.self, from: data)

        XCTAssertEqual(decoded.scrollOffsets, offsets)
    }

    func testViewStatePayloadFiltersInvalidContainersAndOffsets() {
        let id = UUID()
        let windowId = UUID()
        let offsets: NSDictionary = [
            "stable": NSDictionary(dictionary: ["x": 12.5, "y": -8]),
            "": NSDictionary(dictionary: ["x": 1, "y": 2]),
            "nan": NSDictionary(dictionary: ["x": Double.nan, "y": 0]),
            "infinite": NSDictionary(dictionary: ["x": Double.infinity, "y": 0]),
            "missing-y": NSDictionary(dictionary: ["x": 1]),
            "wrong-shape": "invalid",
        ]
        let options: NSDictionary = [
            RuntimeBridgeContract.tabId: id.uuidString,
            RuntimeBridgeContract.windowId: windowId.uuidString,
            RuntimeBridgeContract.scrollOffsets: offsets,
        ]

        let payload = RuntimeTabMutationContract.viewState(from: options)

        XCTAssertEqual(payload?.tabId, id)
        XCTAssertEqual(payload?.windowId, windowId)
        XCTAssertEqual(
            payload?.scrollOffsets,
            ["stable": TabScrollOffset(x: 12.5, y: -8)]
        )
    }

    @MainActor
    func testViewStateReportUpdatesOwningWindowInsteadOfActiveWindow() async {
        let tabId = UUID()
        let firstWindow = BrowserViewModel()
        firstWindow.tabs = [Tab(id: tabId, title: "First window")]
        let otherOffsets = ["scroll:other": TabScrollOffset(x: 0, y: 40)]
        let secondWindow = BrowserViewModel()
        secondWindow.tabs = [Tab(title: "Second window", scrollOffsets: otherOffsets)]
        XCTAssertTrue(BrowserViewModel.active === secondWindow)

        let options: NSDictionary = [
            RuntimeBridgeContract.tabId: tabId.uuidString,
            RuntimeBridgeContract.windowId: firstWindow.windowId.uuidString,
            RuntimeBridgeContract.scrollOffsets: NSDictionary(dictionary: [
                "scroll:main": NSDictionary(dictionary: ["x": 0, "y": 240]),
            ]),
        ]
        TabModule().reportViewState(options)
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.main.async { continuation.resume() }
        }

        XCTAssertEqual(
            firstWindow.tabs[0].scrollOffsets,
            ["scroll:main": TabScrollOffset(x: 0, y: 240)]
        )
        XCTAssertEqual(secondWindow.tabs[0].scrollOffsets, otherOffsets)
        withExtendedLifetime((firstWindow, secondWindow)) {}
    }

    @MainActor
    func testViewStateReportDistinguishesWindowsRestoringSamePersistedTab() async throws {
        let tabId = UUID()
        let originalOffsets = ["scroll:main": TabScrollOffset(x: 0, y: 40)]
        let persistedData = try JSONEncoder().encode([
            PersistedTab(from: Tab(id: tabId, title: "Shared tab", scrollOffsets: originalOffsets)),
        ])
        let defaults = UserDefaults.standard
        let previousData = defaults.data(forKey: "persistedTabs")
        defaults.set(persistedData, forKey: "persistedTabs")

        let firstWindow = BrowserViewModel()
        let secondWindow = BrowserViewModel()
        defer {
            firstWindow.saveTabs()
            secondWindow.saveTabs()
            if let previousData {
                defaults.set(previousData, forKey: "persistedTabs")
            } else {
                defaults.removeObject(forKey: "persistedTabs")
            }
        }
        XCTAssertEqual(firstWindow.tabs.map(\.id), [tabId])
        XCTAssertEqual(secondWindow.tabs.map(\.id), [tabId])
        XCTAssertNotEqual(firstWindow.windowId, secondWindow.windowId)

        let reportedOffsets = ["scroll:main": TabScrollOffset(x: 0, y: 360)]
        let options: NSDictionary = [
            RuntimeBridgeContract.tabId: tabId.uuidString,
            RuntimeBridgeContract.windowId: secondWindow.windowId.uuidString,
            RuntimeBridgeContract.scrollOffsets: NSDictionary(dictionary: [
                "scroll:main": NSDictionary(dictionary: ["x": 0, "y": 360]),
            ]),
        ]
        TabModule().reportViewState(options)
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.main.async { continuation.resume() }
        }

        XCTAssertEqual(firstWindow.tabs[0].scrollOffsets, originalOffsets)
        XCTAssertEqual(secondWindow.tabs[0].scrollOffsets, reportedOffsets)
        withExtendedLifetime((firstWindow, secondWindow)) {}
    }

    @MainActor
    func testViewStateReportRejectsReplacedGuestGeneration() async {
        let tabId = UUID()
        let window = BrowserViewModel()
        window.tabs = [Tab(id: tabId, title: "Replacement", reloadNonce: 8)]

        let staleReport: NSDictionary = [
            RuntimeBridgeContract.tabId: tabId.uuidString,
            RuntimeBridgeContract.windowId: window.windowId.uuidString,
            RuntimeBridgeContract.viewStateReloadKey: 7,
            RuntimeBridgeContract.scrollOffsets: NSDictionary(dictionary: [
                "scroll:main": NSDictionary(dictionary: ["x": 0, "y": 240]),
            ]),
        ]
        TabModule().reportViewState(staleReport)
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.main.async { continuation.resume() }
        }
        XCTAssertEqual(window.tabs[0].scrollOffsets, [:])

        let currentReport: NSDictionary = [
            RuntimeBridgeContract.tabId: tabId.uuidString,
            RuntimeBridgeContract.windowId: window.windowId.uuidString,
            RuntimeBridgeContract.viewStateReloadKey: 8,
            RuntimeBridgeContract.scrollOffsets: NSDictionary(dictionary: [
                "scroll:main": NSDictionary(dictionary: ["x": 0, "y": 360]),
            ]),
        ]
        TabModule().reportViewState(currentReport)
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.main.async { continuation.resume() }
        }
        XCTAssertEqual(
            window.tabs[0].scrollOffsets,
            ["scroll:main": TabScrollOffset(x: 0, y: 360)]
        )
        withExtendedLifetime(window) {}
    }

    @MainActor
    func testNativePresenterLookupDistinguishesIdenticalRestoredGuestSessions() {
        let tabId = UUID()
        let firstWindow = BrowserViewModel()
        let secondWindow = BrowserViewModel()
        firstWindow.tabs = [Tab(id: tabId, title: "First window", reloadNonce: 7)]
        secondWindow.tabs = [Tab(id: tabId, title: "Second window", reloadNonce: 7)]

        XCTAssertTrue(BrowserViewModel.instance(
            windowId: firstWindow.windowId, containingTabId: tabId, reloadNonce: 7
        ) === firstWindow)
        XCTAssertTrue(BrowserViewModel.instance(
            windowId: secondWindow.windowId, containingTabId: tabId, reloadNonce: 7
        ) === secondWindow)
        XCTAssertNil(BrowserViewModel.instance(
            windowId: secondWindow.windowId, containingTabId: tabId, reloadNonce: 8
        ))
        withExtendedLifetime((firstWindow, secondWindow)) {}
    }

    func testRootIdentityIncludesCanonicalRuntimeFingerprint() {
        let tabId = UUID()
        let windowId = UUID()
        let first = SingleTabRootIdentity(
            tabId: tabId, windowId: windowId, runtimeFingerprint: "script.first", rebuildGeneration: 0,
            contentVariant: "guest"
        )
        let replacement = SingleTabRootIdentity(
            tabId: tabId, windowId: windowId, runtimeFingerprint: "script.replacement", rebuildGeneration: 0,
            contentVariant: "guest"
        )

        XCTAssertNotEqual(first, replacement)
        XCTAssertEqual(first, SingleTabRootIdentity(
            tabId: tabId, windowId: windowId, runtimeFingerprint: "script.first", rebuildGeneration: 0,
            contentVariant: "guest"
        ))
    }

    func testRootIdentitySeparatesTabBackedSystemPages() {
        let tabId = UUID()
        let windowId = UUID()

        XCTAssertNotEqual(
            SingleTabRootIdentity(
                tabId: tabId, windowId: windowId, runtimeFingerprint: "system",
                rebuildGeneration: 0, contentVariant: "history"
            ),
            SingleTabRootIdentity(
                tabId: tabId, windowId: windowId, runtimeFingerprint: "system",
                rebuildGeneration: 0, contentVariant: "bookmarks"
            )
        )
    }

    func testSameFingerprintKeepsRootIdentityAcrossGuestSessions() {
        let tabId = UUID()
        let windowId = UUID()
        let original = Tab(
            id: tabId, title: "Realm A", appId: "realm.a", unifiedScript: "shared script", reloadNonce: 3
        )
        let replacement = Tab(
            id: tabId, title: "Realm B", appId: "realm.b", unifiedScript: "shared script", reloadNonce: 4
        )
        let fingerprint = RuntimeInstancePool.canonicalFingerprint(original.runtimeFingerprint)

        XCTAssertEqual(fingerprint, RuntimeInstancePool.canonicalFingerprint(replacement.runtimeFingerprint))
        XCTAssertEqual(
            SingleTabRootIdentity(
                tabId: tabId, windowId: windowId, runtimeFingerprint: fingerprint, rebuildGeneration: 0,
                contentVariant: "guest"
            ),
            SingleTabRootIdentity(
                tabId: tabId,
                windowId: windowId,
                runtimeFingerprint: RuntimeInstancePool.canonicalFingerprint(replacement.runtimeFingerprint),
                rebuildGeneration: 0,
                contentVariant: "guest"
            )
        )
    }

    func testViewStatePayloadRejectsInvalidTabID() {
        let options: NSDictionary = [
            RuntimeBridgeContract.tabId: "not-a-uuid",
            RuntimeBridgeContract.windowId: UUID().uuidString,
            RuntimeBridgeContract.scrollOffsets: NSDictionary(),
        ]

        XCTAssertNil(RuntimeTabMutationContract.viewState(from: options))
    }

    func testViewStatePayloadRejectsMissingWindowID() {
        let options: NSDictionary = [
            RuntimeBridgeContract.tabId: UUID().uuidString,
            RuntimeBridgeContract.scrollOffsets: NSDictionary(),
        ]

        XCTAssertNil(RuntimeTabMutationContract.viewState(from: options))
    }
}
