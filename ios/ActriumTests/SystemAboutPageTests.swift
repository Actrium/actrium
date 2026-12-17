import XCTest
@testable import Actrium

@MainActor
final class SystemAboutPageTests: XCTestCase {

    private var savedPersistedTabs: Data?
    private var savedCurrentTabId: String?
    private var savedRedeemedRealms: [String]?

    override func setUp() {
        super.setUp()
        savedPersistedTabs = UserDefaults.standard.data(forKey: "persistedTabs")
        savedCurrentTabId = UserDefaults.standard.string(forKey: "currentTabId")
        savedRedeemedRealms = UserDefaults.standard.stringArray(forKey: "actr.redeemedRealms")
        UserDefaults.standard.removeObject(forKey: "persistedTabs")
        UserDefaults.standard.removeObject(forKey: "currentTabId")
        UserDefaults.standard.removeObject(forKey: "actr.redeemedRealms")
        HistoryRepository().clearAll()
        _ = BrowserDataRepository.shared.clearHistory()
    }

    override func tearDown() {
        if let savedPersistedTabs {
            UserDefaults.standard.set(savedPersistedTabs, forKey: "persistedTabs")
        } else {
            UserDefaults.standard.removeObject(forKey: "persistedTabs")
        }
        if let savedCurrentTabId {
            UserDefaults.standard.set(savedCurrentTabId, forKey: "currentTabId")
        } else {
            UserDefaults.standard.removeObject(forKey: "currentTabId")
        }
        if let savedRedeemedRealms {
            UserDefaults.standard.set(savedRedeemedRealms, forKey: "actr.redeemedRealms")
        } else {
            UserDefaults.standard.removeObject(forKey: "actr.redeemedRealms")
        }
        HistoryRepository().clearAll()
        _ = BrowserDataRepository.shared.clearHistory()
        BrowserViewModel.refreshBookmarksInAllWindows()
        super.tearDown()
    }

    private func makeViewModelWithGuestTab() -> (BrowserViewModel, Tab) {
        let viewModel = BrowserViewModel()
        let guestTab = Tab(
            title: "Guest",
            url: URL(string: "https://guest.example")!,
            appId: "guest-app",
            unifiedScript: "console.log('guest')",
            capabilityManifestJSON: "{\"hostModules\":{}}"
        )
        viewModel.tabs = [guestTab]
        viewModel.currentTabId = guestTab.id
        viewModel.tabSlotPositions[guestTab.id] = 0
        return (viewModel, guestTab)
    }

    func testSystemTabTypeParsing() {
        XCTAssertEqual(SystemTabType.from(input: "about:history"), .history)
        XCTAssertEqual(SystemTabType.from(input: "  about:bookmarks\n"), .bookmarks)
        XCTAssertEqual(SystemTabType.from(input: "ABOUT:History"), .history)
        XCTAssertEqual(SystemTabType.from(input: "About:Bookmarks"), .bookmarks)
        XCTAssertEqual(SystemTabType.from(input: "about:login"), .login)
        XCTAssertEqual(SystemTabType.from(input: "about:settings"), .settings)
        XCTAssertEqual(SystemTabType.from(input: "about:globalSearch"), .globalSearch)
        XCTAssertEqual(SystemTabType.from(input: "ABOUT:GLOBALSEARCH"), .globalSearch)

        for invalid in [
            "about:unknown", "about:blank", "about:",
            "about:history?tab=1", "about:history#section",
            "https://example.com/about:history", "history"
        ] {
            XCTAssertNil(SystemTabType.from(input: invalid), "Expected nil for \(invalid)")
        }

        let allTypes: [SystemTabType] = [.history, .bookmarks, .login, .settings, .globalSearch]
        for type in allTypes {
            XCTAssertEqual(SystemTabType.from(url: type.aboutURL), type)
            XCTAssertEqual(type.isTabBacked, [SystemTabType.history, .bookmarks, .login].contains(type))
        }
    }

    func testSubmitAddressConvertsGuestTabInPlaceAndBackToWeb() {
        let (viewModel, guestTab) = makeViewModelWithGuestTab()

        viewModel.submitAddress("about:history")

        XCTAssertEqual(viewModel.tabs.count, 1)
        let converted = viewModel.tabs[0]
        XCTAssertEqual(converted.id, guestTab.id)
        XCTAssertEqual(converted.systemTabType, .history)
        XCTAssertEqual(converted.url, SystemTabType.history.aboutURL)
        XCTAssertEqual(converted.title, "History")
        XCTAssertNil(converted.unifiedScript)
        XCTAssertNil(converted.appId)
        XCTAssertNil(converted.capabilityManifestJSON)
        XCTAssertFalse(converted.hasGuestRuntime)
        XCTAssertFalse(converted.isWebPage)
        XCTAssertNil(viewModel.systemTabs[.history])
        XCTAssertNil(viewModel.currentSystemTabType)

        viewModel.submitAddress("example.com")

        XCTAssertEqual(viewModel.tabs.count, 1)
        let webTab = viewModel.tabs[0]
        XCTAssertEqual(webTab.id, guestTab.id)
        XCTAssertNil(webTab.systemTabType)
        XCTAssertTrue(webTab.isWebPage)
        XCTAssertEqual(webTab.url?.absoluteString, "https://example.com")
    }

    func testSubmitAddressRejectsUnknownAboutWithoutSearching() {
        let (viewModel, guestTab) = makeViewModelWithGuestTab()
        var searchRequests = 0
        let observer = NotificationCenter.default.addObserver(
            forName: .searchInputChangedFromNative,
            object: nil,
            queue: nil
        ) { _ in
            searchRequests += 1
        }
        defer { NotificationCenter.default.removeObserver(observer) }

        viewModel.submitAddress("about:unknown")
        viewModel.submitAddress("about:blank")
        viewModel.submitAddress("about:history?x=1")

        XCTAssertEqual(searchRequests, 0)
        XCTAssertEqual(viewModel.tabs.count, 1)
        XCTAssertEqual(viewModel.tabs[0].id, guestTab.id)
        XCTAssertNil(viewModel.tabs[0].systemTabType)
        XCTAssertNil(viewModel.currentSystemTabType)
    }

    func testAboutHistoryThenBookmarksBackAndForward() {
        let (viewModel, guestTab) = makeViewModelWithGuestTab()

        viewModel.submitAddress("about:history")
        viewModel.submitAddress("about:bookmarks")

        XCTAssertEqual(viewModel.tabs.count, 1)
        XCTAssertEqual(viewModel.tabs[0].id, guestTab.id)
        XCTAssertEqual(viewModel.tabs[0].systemTabType, .bookmarks)
        XCTAssertTrue(viewModel.canGoBack(for: guestTab.id))

        viewModel.goBack()
        XCTAssertEqual(viewModel.tabs[0].systemTabType, .history)
        XCTAssertEqual(viewModel.tabs[0].url, SystemTabType.history.aboutURL)
        XCTAssertTrue(viewModel.canGoForward(for: guestTab.id))

        viewModel.goForward()
        XCTAssertEqual(viewModel.tabs[0].systemTabType, .bookmarks)
        XCTAssertEqual(viewModel.tabs[0].url, SystemTabType.bookmarks.aboutURL)
    }

    func testUniversalLinkReusesFreshPhoneWelcomeTab() {
        let viewModel = BrowserViewModel()
        let initialCount = viewModel.tabs.count

        let welcomeTab = viewModel.addNewTab()
        viewModel.submitAddress("about:bookmarks")
        XCTAssertEqual(viewModel.tabs.count, initialCount + 1)
        XCTAssertEqual(viewModel.currentTabId, welcomeTab.id)

        let linkedTab = Tab(title: "Linked", appId: "linked-app")
        viewModel.adoptUniversalLinkTab(linkedTab)

        XCTAssertEqual(viewModel.tabs.count, initialCount + 1)
        XCTAssertEqual(viewModel.tabs.last?.id, linkedTab.id)
        XCTAssertEqual(viewModel.currentTabId, linkedTab.id)
        XCTAssertEqual(viewModel.tabSlotPositions[linkedTab.id], initialCount)

        viewModel.submitAddress("about:history")
        let secondLink = Tab(title: "Second Link", appId: "second-linked-app")
        viewModel.adoptUniversalLinkTab(secondLink)

        XCTAssertEqual(viewModel.tabs.count, initialCount + 2)
        XCTAssertEqual(viewModel.currentTabId, secondLink.id)
    }

    func testOpenSystemTabDeduplicatesAndKeepsOverlaysSeparate() {
        let viewModel = BrowserViewModel()
        let initialCount = viewModel.tabs.count

        let historyTab = viewModel.openSystemTab(.history)
        XCTAssertEqual(viewModel.tabs.count, initialCount + 1)
        XCTAssertEqual(viewModel.currentTabId, historyTab.id)
        XCTAssertEqual(historyTab.url, SystemTabType.history.aboutURL)

        let firstNonce = viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce ?? 0
        let focusedAgain = viewModel.openSystemTab(.history)
        XCTAssertEqual(viewModel.tabs.count, initialCount + 1)
        XCTAssertEqual(viewModel.currentTabId, historyTab.id)
        XCTAssertEqual(focusedAgain.id, historyTab.id)
        XCTAssertEqual(
            viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce,
            firstNonce &+ 1
        )

        let settingsTab = viewModel.openSystemTab(.settings)
        let searchTab = viewModel.openSystemTab(.globalSearch)
        XCTAssertEqual(viewModel.tabs.count, initialCount + 1)
        XCTAssertNotNil(viewModel.systemTabs[.settings])
        XCTAssertNotNil(viewModel.systemTabs[.globalSearch])
        XCTAssertFalse(viewModel.tabs.contains { $0.id == settingsTab.id || $0.id == searchTab.id })
    }

    func testSetHistoryPageAndDeleteBookmarkValidateOwningTab() {
        let viewModel = BrowserViewModel()
        let historyVM = HistoryViewModel()
        viewModel.historyVM = historyVM
        let historyTab = viewModel.openSystemTab(.history)
        let bookmarksTab = viewModel.openSystemTab(.bookmarks)

        let address = "https://about-page-\(UUID().uuidString.lowercased()).example/Docs"
        XCTAssertTrue(
            BrowserDataRepository.shared.setBookmark(
                title: "Library Bookmark",
                address: address,
                favicon: nil,
                bookmarked: true
            )
        )
        viewModel.refreshBookmarks()
        guard let bookmark = viewModel.bookmarks.first(where: { $0.address == address }) else {
            return XCTFail("Expected inserted bookmark to load")
        }
        defer {
            _ = BrowserDataRepository.shared.deleteBookmark(address: address)
            BrowserViewModel.refreshBookmarksInAllWindows()
        }

        let historyNonce = viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce ?? 0
        viewModel.setHistoryPage(tabId: bookmarksTab.id, page: 0)
        XCTAssertEqual(viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce, historyNonce)

        viewModel.setHistoryPage(tabId: historyTab.id, page: 99)
        XCTAssertEqual(viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce, historyNonce)

        // Foreign / unknown tab ids must not delete the bookmark.
        viewModel.deleteBookmarkFromLibrary(tabId: historyTab.id, bookmarkId: bookmark.id)
        viewModel.deleteBookmarkFromLibrary(tabId: UUID(), bookmarkId: bookmark.id)
        XCTAssertTrue(BrowserDataRepository.shared.loadBookmarks().contains { $0.id == bookmark.id })

        let bookmarkNonce = viewModel.tabs.first(where: { $0.id == bookmarksTab.id })?.reloadNonce ?? 0
        viewModel.deleteBookmarkFromLibrary(tabId: bookmarksTab.id, bookmarkId: bookmark.id)
        XCTAssertFalse(BrowserDataRepository.shared.loadBookmarks().contains { $0.id == bookmark.id })
        XCTAssertEqual(
            viewModel.tabs.first(where: { $0.id == bookmarksTab.id })?.reloadNonce,
            bookmarkNonce &+ 1
        )
    }

    func testDeleteHistoryItemFromLibraryAndRecordVisitGuard() {
        let viewModel = BrowserViewModel()
        let historyVM = HistoryViewModel()
        viewModel.historyVM = historyVM
        let historyTab = viewModel.openSystemTab(.history)
        let bookmarksTab = viewModel.openSystemTab(.bookmarks)

        let aboutTab = Tab(title: "History", url: SystemTabType.history.aboutURL, systemTabType: .history)
        historyVM.recordVisit(tab: aboutTab)
        XCTAssertFalse(HistoryRepository().getAll().contains { $0.appURL?.scheme == "about" })

        let historyItem = HistoryItem(
            id: UUID(),
            title: "Visited",
            appURL: URL(string: "https://history-delete-\(UUID().uuidString.lowercased()).example"),
            visitTime: Date()
        )
        HistoryRepository().addVisit(id: historyItem.id, title: historyItem.title, appURL: historyItem.appURL, appId: nil)
        historyVM.loadAll()
        XCTAssertTrue(historyVM.allItems.contains { $0.id == historyItem.id })

        // Deletions come from the visible History page, so make it current
        // before capturing the nonce the delete is expected to bump.
        viewModel.switchToTab(id: historyTab.id)
        let nonce = viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce ?? 0
        viewModel.deleteHistoryItemFromLibrary(tabId: bookmarksTab.id, itemId: historyItem.id.uuidString)
        XCTAssertTrue(historyVM.allItems.contains { $0.id == historyItem.id })

        viewModel.deleteHistoryItemFromLibrary(tabId: historyTab.id, itemId: historyItem.id.uuidString)
        XCTAssertFalse(historyVM.allItems.contains { $0.id == historyItem.id })
        XCTAssertFalse(HistoryRepository().getAll().contains { $0.id == historyItem.id })
        XCTAssertEqual(viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce, nonce &+ 1)
    }

    func testDeleteHistoryItemFromLibraryDoesNotReloadHiddenHistoryTab() {
        let historyVM = HistoryViewModel()
        let viewModel = BrowserViewModel(historyVM: historyVM)
        let historyTab = viewModel.openSystemTab(.history)
        let bookmarksTab = viewModel.openSystemTab(.bookmarks)

        let historyItem = HistoryItem(
            id: UUID(),
            title: "Hidden delete",
            appURL: URL(string: "https://history-hidden-\(UUID().uuidString.lowercased()).example"),
            visitTime: Date()
        )
        HistoryRepository().addVisit(id: historyItem.id, title: historyItem.title, appURL: historyItem.appURL, appId: nil)
        historyVM.loadAll()

        // Another tab is current: a hidden History page cannot observe this
        // mutation, so it is refreshed on entry instead of reloaded here.
        viewModel.switchToTab(id: bookmarksTab.id)
        let nonce = viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce ?? 0
        viewModel.deleteHistoryItemFromLibrary(tabId: historyTab.id, itemId: historyItem.id.uuidString)

        XCTAssertFalse(historyVM.allItems.contains { $0.id == historyItem.id })
        XCTAssertFalse(HistoryRepository().getAll().contains { $0.id == historyItem.id })
        XCTAssertEqual(viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce, nonce)
    }

    func testLoadPersistedTabsSkipsAboutTabs() {
        let webId = UUID()
        let persisted = [
            PersistedTab(
                id: UUID(),
                title: "History",
                icon: nil,
                appUrl: SystemTabType.history.aboutURL
            ),
            PersistedTab(
                id: webId,
                title: "Web",
                icon: nil,
                appUrl: URL(string: "https://persisted.example")!
            )
        ]
        let data = try? JSONEncoder().encode(persisted)
        UserDefaults.standard.set(data, forKey: "persistedTabs")

        let viewModel = BrowserViewModel()
        XCTAssertEqual(viewModel.tabs.count, 1)
        XCTAssertEqual(viewModel.tabs.first?.id, webId)
        XCTAssertEqual(viewModel.tabs.first?.url?.absoluteString, "https://persisted.example")
    }

    func testLoadPersistedTabsRestoresPlaceholderAsPhoneStartPage() {
        // A phone "new tab" persists no address and no content. Restoring that
        // row must still render the start page instead of an RN shell stuck on
        // "Waiting for tab config...".
        let placeholderId = UUID()
        let persisted = [
            PersistedTab(
                id: placeholderId,
                title: "New Tab",
                icon: nil,
                appUrl: nil
            )
        ]
        let data = try? JSONEncoder().encode(persisted)
        UserDefaults.standard.set(data, forKey: "persistedTabs")

        let viewModel = BrowserViewModel()

        XCTAssertEqual(viewModel.tabs.count, 1)
        XCTAssertEqual(viewModel.tabs.first?.id, placeholderId)
        XCTAssertEqual(viewModel.tabs.first?.isPhoneStartPage, true)
    }

    func testLoadPersistedTabsRestoresRedeemedRealmTabs() throws {
        // A Realm this installation was admitted to can re-acquire its Front
        // after a restart, so its tab shell is restored for the switcher. The
        // web tab comes first so restoring does not kick off a network
        // discovery for the current tab.
        UserDefaults.standard.set(["k7m2q9xh@acme.com"], forKey: "actr.redeemedRealms")
        let webId = UUID()
        let realmId = UUID()
        let realmAddress = try XCTUnwrap(URL(string: "actr://acme.com/k7m2q9xh"))
        let persisted = [
            PersistedTab(
                id: webId,
                title: "Web",
                icon: nil,
                appUrl: URL(string: "https://persisted.example")!
            ),
            PersistedTab(
                id: realmId,
                title: "Realm",
                icon: nil,
                appUrl: realmAddress
            )
        ]
        UserDefaults.standard.set(try JSONEncoder().encode(persisted), forKey: "persistedTabs")

        let viewModel = BrowserViewModel()

        XCTAssertEqual(viewModel.tabs.map(\.id), [webId, realmId])
        XCTAssertEqual(viewModel.tabs.last?.title, "Realm")
        XCTAssertEqual(viewModel.tabs.last?.url, realmAddress)
        XCTAssertEqual(viewModel.currentTabId, webId)
    }

    func testLoadPersistedTabsSkipsUnredeemedRealmTabs() throws {
        // No admission for this Realm: restoring the shell would only show a
        // dead tab, so it is dropped like before.
        let webId = UUID()
        let persisted = [
            PersistedTab(
                id: webId,
                title: "Web",
                icon: nil,
                appUrl: URL(string: "https://persisted.example")!
            ),
            PersistedTab(
                id: UUID(),
                title: "Realm",
                icon: nil,
                appUrl: URL(string: "actr://acme.com/k7m2q9xh")!
            )
        ]
        UserDefaults.standard.set(try JSONEncoder().encode(persisted), forKey: "persistedTabs")

        let viewModel = BrowserViewModel()

        XCTAssertEqual(viewModel.tabs.map(\.id), [webId])
    }

    func testReloadImportedRealmTabRestartsFrontWithoutFileLookup() throws {
        // A loaded Realm tab keeps the actr:// address, not a package path, so
        // reload must restart the imported Front through the reload nonce
        // instead of looking for a file at the address.
        let realmAddress = try XCTUnwrap(URL(string: "actr://acme.com/k7m2q9xh"))
        let realmTab = Tab(
            title: "Realm",
            url: realmAddress,
            appId: "realm.acme",
            unifiedScript: "console.log('front')",
            guestExtractedPath: "/tmp/actr-front"
        )
        let viewModel = BrowserViewModel()
        viewModel.tabs = [realmTab]
        viewModel.currentTabId = realmTab.id

        viewModel.reloadCurrentTab()

        XCTAssertEqual(viewModel.tabs[0].reloadNonce, realmTab.reloadNonce + 1)
    }

    func testRealmDiscoveryKeepsWebTabOnItsPage() throws {
        // Submitting an actr:// address must not rewrite the web tab's URL or
        // flip its renderer while discovery runs; only the pending address is
        // recorded, so the page and Back survive a pending or failed open.
        let webURL = try XCTUnwrap(URL(string: "https://example.com/article"))
        let webTab = Tab(title: "Article", url: webURL)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [webTab]
        viewModel.currentTabId = webTab.id

        viewModel.submitAddress("actr://realm.example/echo")
        defer { viewModel.cancelRealmNavigationsForTesting(webTab.id) }

        XCTAssertTrue(viewModel.tabs[0].isWebPage)
        XCTAssertEqual(viewModel.tabs[0].url, webURL)
        XCTAssertEqual(
            viewModel.pendingRealmAddressesForTesting[webTab.id]?.absoluteString,
            "actr://realm.example/echo"
        )
        XCTAssertNotNil(viewModel.realmNavigationsForTesting[webTab.id])
    }

    func testRealmDiscoveryKeepsStartPage() {
        // A start-page tab stays a start page until the Front imports.
        let viewModel = BrowserViewModel()
        let shellTab = Tab(title: "Start", htmlContent: "<!DOCTYPE html>", unifiedScript: "/* shell */")
        viewModel.tabs = [shellTab]
        viewModel.currentTabId = shellTab.id

        viewModel.submitAddress("actr://realm.example/echo")
        defer { viewModel.cancelRealmNavigationsForTesting(shellTab.id) }

        XCTAssertTrue(viewModel.tabs[0].isPhoneStartPage)
        XCTAssertNil(viewModel.tabs[0].url)
        XCTAssertNotNil(viewModel.pendingRealmAddressesForTesting[shellTab.id])
    }

    func testReloadRetriesPendingRealmDiscovery() throws {
        // After discovery fails, the pending address stays; reload retries the
        // funnel rather than reloading the web page.
        let realmAddress = try XCTUnwrap(URL(string: "actr://realm.example/echo"))
        let webURL = try XCTUnwrap(URL(string: "https://example.com/article"))
        let webTab = Tab(title: "Article", url: webURL)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [webTab]
        viewModel.currentTabId = webTab.id
        viewModel.pendingRealmAddressesForTesting = [webTab.id: realmAddress]

        viewModel.reloadCurrentTab()
        defer { viewModel.cancelRealmNavigationsForTesting(webTab.id) }

        XCTAssertNotNil(viewModel.realmNavigationsForTesting[webTab.id])
        XCTAssertTrue(viewModel.tabs[0].isWebPage)
        XCTAssertEqual(viewModel.tabs[0].url, webURL)
    }

    func testWebNavigationClearsPendingRealmAddress() throws {
        // A committed web navigation (link, Back/Forward) supersedes the pending
        // Realm open, so reload reloads the page instead of starting discovery.
        let realmAddress = try XCTUnwrap(URL(string: "actr://realm.example/echo"))
        let startURL = try XCTUnwrap(URL(string: "https://example.com/a"))
        let nextURL = try XCTUnwrap(URL(string: "https://example.com/b"))
        let webTab = Tab(title: "A", url: startURL)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [webTab]
        viewModel.currentTabId = webTab.id
        viewModel.pendingRealmAddressesForTesting = [webTab.id: realmAddress]

        viewModel.handleWebNavigationFinished(tabId: webTab.id, url: nextURL, title: "B")

        XCTAssertNil(viewModel.pendingRealmAddressesForTesting[webTab.id])
        viewModel.reloadCurrentTab()
        XCTAssertNil(viewModel.realmNavigationsForTesting[webTab.id])
        XCTAssertTrue(viewModel.tabs[0].isWebPage)
        XCTAssertEqual(viewModel.tabs[0].url, nextURL)
    }

    func testExplicitRealmNavigationClearsDeferredRestore() throws {
        // A restored Realm tab keeps its address in `deferredRealmAddresses` so
        // selecting it retries discovery. An explicit navigation must supersede
        // that restore; otherwise switching away cancels the explicit load and
        // switching back silently reopens the previous Realm.
        let realmAddress = try XCTUnwrap(URL(string: "actr://acme.com/k7m2q9xh"))
        let realmTab = Tab(title: "Realm", url: realmAddress)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [realmTab]
        viewModel.currentTabId = realmTab.id
        viewModel.deferredRealmAddressesForTesting = [realmTab.id: realmAddress]
        XCTAssertEqual(viewModel.deferredRealmAddressesForTesting[realmTab.id], realmAddress)

        // A malformed address keeps discovery off the network; the deferred
        // entry is cleared before the address is validated.
        viewModel.openRealmRoute(.address("not-an-actr-uri"))

        XCTAssertNil(viewModel.deferredRealmAddressesForTesting[realmTab.id])
    }

    func testSubmitAddressOverlaySystemPagesKeepCurrentTab() {
        let (viewModel, guestTab) = makeViewModelWithGuestTab()

        viewModel.submitAddress("about:settings")

        XCTAssertEqual(viewModel.tabs.count, 1)
        XCTAssertEqual(viewModel.tabs[0].id, guestTab.id)
        XCTAssertNil(viewModel.tabs[0].systemTabType)
        XCTAssertEqual(viewModel.tabs[0].unifiedScript, "console.log('guest')")
        XCTAssertFalse(viewModel.canGoBack(for: guestTab.id))
        XCTAssertNotNil(viewModel.systemTabs[.settings])

        viewModel.submitAddress("about:globalSearch")

        XCTAssertEqual(viewModel.tabs.count, 1)
        XCTAssertEqual(viewModel.tabs[0].id, guestTab.id)
        XCTAssertNil(viewModel.tabs[0].systemTabType)
        XCTAssertEqual(viewModel.tabs[0].unifiedScript, "console.log('guest')")
        XCTAssertFalse(viewModel.canGoBack(for: guestTab.id))
        XCTAssertNotNil(viewModel.systemTabs[.globalSearch])
        XCTAssertEqual(viewModel.currentSystemTabType, .globalSearch)
    }

    func testBackToWebAfterAboutSeedsCommittedURLForPersistence() throws {
        let (viewModel, guestTab) = makeViewModelWithGuestTab()
        let webURL = try XCTUnwrap(URL(string: "https://restored-web.example/docs"))

        // RN `onTabUpdated` records settled web addresses in the tab's stack.
        viewModel.recordVisitedURL(webURL, for: guestTab.id)
        viewModel.submitAddress("about:history")

        XCTAssertEqual(viewModel.tabs[0].systemTabType, .history)
        XCTAssertTrue(viewModel.canGoBack(for: guestTab.id))

        viewModel.goBack()

        XCTAssertNil(viewModel.tabs[0].systemTabType)
        XCTAssertEqual(viewModel.tabs[0].url, webURL)

        // Simulate backgrounding before the recreated WKWebView commits.
        viewModel.saveTabs()
        let data = try XCTUnwrap(UserDefaults.standard.data(forKey: "persistedTabs"))
        let persisted = try JSONDecoder().decode([PersistedTab].self, from: data)
        XCTAssertEqual(persisted.first?.appUrl?.absoluteString, webURL.absoluteString)
    }

    func testSwitchToOpenLibraryTabRefreshesDataAndReloadsNonce() {
        let historyVM = HistoryViewModel()
        let viewModel = BrowserViewModel(historyVM: historyVM)
        let historyTab = viewModel.openSystemTab(.history)
        let bookmarksTab = viewModel.openSystemTab(.bookmarks)
        viewModel.switchToTab(id: historyTab.id)
        let bookmarksNonce = viewModel.tabs.first(where: { $0.id == bookmarksTab.id })?.reloadNonce ?? 0

        let address = "https://switch-refresh-\(UUID().uuidString.lowercased()).example/docs"
        XCTAssertTrue(
            BrowserDataRepository.shared.setBookmark(
                title: "Switch Refresh",
                address: address,
                favicon: nil,
                bookmarked: true
            )
        )
        let historyItem = HistoryItem(
            id: UUID(),
            title: "Switch Refresh Visit",
            appURL: URL(string: "https://switch-refresh-history-\(UUID().uuidString.lowercased()).example"),
            visitTime: Date()
        )
        HistoryRepository().addVisit(id: historyItem.id, title: historyItem.title, appURL: historyItem.appURL, appId: nil)
        defer {
            _ = BrowserDataRepository.shared.deleteBookmark(address: address)
            BrowserViewModel.refreshBookmarksInAllWindows()
        }
        XCTAssertFalse(viewModel.bookmarks.contains { $0.address == address })
        XCTAssertFalse(historyVM.allItems.contains { $0.id == historyItem.id })

        viewModel.switchToTab(id: bookmarksTab.id)

        XCTAssertTrue(viewModel.bookmarks.contains { $0.address == address })
        XCTAssertEqual(
            viewModel.tabs.first(where: { $0.id == bookmarksTab.id })?.reloadNonce,
            bookmarksNonce &+ 1
        )

        let historyNonce = viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce ?? 0
        viewModel.switchToTab(id: historyTab.id)

        XCTAssertTrue(historyVM.allItems.contains { $0.id == historyItem.id })
        XCTAssertEqual(
            viewModel.tabs.first(where: { $0.id == historyTab.id })?.reloadNonce,
            historyNonce &+ 1
        )
    }

    func testLibraryMutationsReloadOpenTabsAcrossWindows() {
        let historyVM = HistoryViewModel()
        let firstWindow = BrowserViewModel(historyVM: historyVM)
        let secondWindow = BrowserViewModel(historyVM: historyVM)
        let firstBookmarks = firstWindow.openSystemTab(.bookmarks)
        let secondBookmarks = secondWindow.openSystemTab(.bookmarks)
        let firstHistory = firstWindow.openSystemTab(.history)
        let secondHistory = secondWindow.openSystemTab(.history)

        let address = "https://cross-window-\(UUID().uuidString.lowercased()).example/docs"
        XCTAssertTrue(
            BrowserDataRepository.shared.setBookmark(
                title: "Cross Window",
                address: address,
                favicon: nil,
                bookmarked: true
            )
        )
        BrowserViewModel.refreshBookmarksInAllWindows()
        guard let bookmark = firstWindow.bookmarks.first(where: { $0.address == address }) else {
            return XCTFail("Expected inserted bookmark to load")
        }

        let historyItem = HistoryItem(
            id: UUID(),
            title: "Cross Window Visit",
            appURL: URL(string: "https://cross-window-history-\(UUID().uuidString.lowercased()).example"),
            visitTime: Date()
        )
        HistoryRepository().addVisit(id: historyItem.id, title: historyItem.title, appURL: historyItem.appURL, appId: nil)
        BrowserViewModel.reloadVisibleHistorySystemTabs()

        let firstBookmarksNonce = firstWindow.tabs.first(where: { $0.id == firstBookmarks.id })?.reloadNonce ?? 0
        let secondBookmarksNonce = secondWindow.tabs.first(where: { $0.id == secondBookmarks.id })?.reloadNonce ?? 0
        let firstHistoryNonce = firstWindow.tabs.first(where: { $0.id == firstHistory.id })?.reloadNonce ?? 0
        let secondHistoryNonce = secondWindow.tabs.first(where: { $0.id == secondHistory.id })?.reloadNonce ?? 0

        firstWindow.deleteBookmarkFromLibrary(tabId: firstBookmarks.id, bookmarkId: bookmark.id)
        secondWindow.deleteHistoryItemFromLibrary(tabId: secondHistory.id, itemId: historyItem.id.uuidString)

        XCTAssertFalse(secondWindow.bookmarks.contains { $0.address == address })
        XCTAssertEqual(
            firstWindow.tabs.first(where: { $0.id == firstBookmarks.id })?.reloadNonce,
            firstBookmarksNonce &+ 1
        )
        XCTAssertEqual(
            secondWindow.tabs.first(where: { $0.id == secondBookmarks.id })?.reloadNonce,
            secondBookmarksNonce &+ 1
        )
        XCTAssertFalse(firstWindow.historyVM?.allItems.contains { $0.id == historyItem.id } ?? true)
        XCTAssertEqual(
            firstWindow.tabs.first(where: { $0.id == firstHistory.id })?.reloadNonce,
            firstHistoryNonce &+ 1
        )
        XCTAssertEqual(
            secondWindow.tabs.first(where: { $0.id == secondHistory.id })?.reloadNonce,
            secondHistoryNonce &+ 1
        )
    }

    func testBackFromBookmarksPreservesHistoryPageIndex() {
        let (viewModel, guestTab) = makeViewModelWithGuestTab()

        viewModel.submitAddress("about:history")
        viewModel.tabs[0].historyPageIndex = 2
        viewModel.submitAddress("about:bookmarks")

        XCTAssertEqual(viewModel.tabs[0].systemTabType, .bookmarks)
        XCTAssertEqual(viewModel.tabs[0].historyPageIndex, 2)

        viewModel.goBack()

        XCTAssertEqual(viewModel.tabs[0].systemTabType, .history)
        XCTAssertEqual(viewModel.tabs[0].historyPageIndex, 2)

        // Out-of-range pages are clamped by the payload builder when history shrinks.
        let config = LibraryTabData.configuration(
            for: .history,
            history: [],
            bookmarks: [],
            historyPage: viewModel.tabs[0].historyPageIndex
        )
        XCTAssertEqual((config["historyPage"] as? [String: Int])?["index"], 0)
        XCTAssertEqual((config["historyPage"] as? [String: Int])?["count"], 1)
    }
}
