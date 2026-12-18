import CryptoKit
import XCTest
import ZIPFoundation
import ActriumCore
@testable import Actrium

final class PhoneTabListFilterTests: XCTestCase {
    private let tabs = [
        Tab(title: "Apple Developer", url: URL(string: "https://developer.apple.com/documentation")!),
        Tab(title: "Swift Forums", url: URL(string: "https://forums.swift.org")!),
        Tab(title: "GitHub", url: URL(string: "https://github.com/actrium/actrium")!)
    ]

    private let bookmarks = [
        AppleBrowserBookmarkItem(
            title: "Apple Documentation",
            address: "https://developer.apple.com/documentation",
            createdAtUnixSeconds: 1_700_000_001
        ),
        AppleBrowserBookmarkItem(
            title: "Swift Evolution",
            address: "https://github.com/swiftlang/swift-evolution",
            createdAtUnixSeconds: 1_700_000_002
        )
    ]

    func testEmptyAndWhitespaceQueriesReturnAllTabs() {
        for query in ["", "   ", "\t\n"] {
            let result = PhoneTabListFilter.tabs(tabs, query: query, displayTitle: \.title)
            XCTAssertEqual(result.map(\.id), tabs.map(\.id))
        }
    }

    func testEmptyAndWhitespaceQueriesReturnAllBookmarks() {
        for query in ["", "   ", "\t\n"] {
            let result = PhoneTabListFilter.bookmarks(bookmarks, query: query)
            XCTAssertEqual(result, bookmarks)
        }
    }

    func testTabsMatchTitleCaseInsensitively() {
        let result = PhoneTabListFilter.tabs(tabs, query: "aPpLe", displayTitle: \.title)
        XCTAssertEqual(result.map(\.id), [tabs[0].id])
    }

    func testBookmarksMatchTitleCaseInsensitively() {
        let result = PhoneTabListFilter.bookmarks(bookmarks, query: "eVoLuTiOn")
        XCTAssertEqual(result, [bookmarks[1]])
    }

    func testTabsMatchURLWhenTitleDoesNotMatch() {
        let result = PhoneTabListFilter.tabs(tabs, query: "SWIFT.ORG", displayTitle: \.title)
        XCTAssertEqual(result.map(\.id), [tabs[1].id])
    }

    func testBookmarksMatchAddressWhenTitleDoesNotMatch() {
        let result = PhoneTabListFilter.bookmarks(bookmarks, query: "apple.com")
        XCTAssertEqual(result, [bookmarks[0]])
    }

    func testSurroundingWhitespaceIsTrimmed() {
        let tabResult = PhoneTabListFilter.tabs(tabs, query: "  github  ", displayTitle: \.title)
        XCTAssertEqual(tabResult.map(\.id), [tabs[2].id])

        let bookmarkResult = PhoneTabListFilter.bookmarks(bookmarks, query: "  swift-evolution  ")
        XCTAssertEqual(bookmarkResult, [bookmarks[1]])
    }

    func testNoMatchesReturnEmptyArrays() {
        XCTAssertTrue(PhoneTabListFilter.tabs(tabs, query: "nonexistent", displayTitle: \.title).isEmpty)
        XCTAssertTrue(PhoneTabListFilter.bookmarks(bookmarks, query: "nonexistent").isEmpty)
    }

    func testBlankTabMatchesDisplayTitleAndNilURLDoesNotCrash() {
        let blankTab = Tab(title: "")
        let tabs = [blankTab, Tab(title: "Example", url: URL(string: "https://example.com")!)]

        let matched = PhoneTabListFilter.tabs(tabs, query: "new tab") { tab in
            tab.title.isEmpty ? "New Tab" : tab.title
        }
        XCTAssertEqual(matched.map(\.id), [blankTab.id])

        let unmatched = PhoneTabListFilter.tabs(tabs, query: "actrium") { tab in
            tab.title.isEmpty ? "New Tab" : tab.title
        }
        XCTAssertTrue(unmatched.isEmpty)
    }

    func testTabsAndBookmarksFilteringAreIndependent() {
        let filteredTabs = PhoneTabListFilter.tabs(tabs, query: "forums", displayTitle: \.title)
        XCTAssertEqual(filteredTabs.map(\.id), [tabs[1].id])
        XCTAssertEqual(PhoneTabListFilter.bookmarks(bookmarks, query: "").count, bookmarks.count)

        let filteredBookmarks = PhoneTabListFilter.bookmarks(bookmarks, query: "documentation")
        XCTAssertEqual(filteredBookmarks, [bookmarks[0]])
        XCTAssertEqual(PhoneTabListFilter.tabs(tabs, query: "", displayTitle: \.title).count, tabs.count)
    }

    func testGroupFilterKeepsUngroupedAndGroupedTabsSeparate() {
        let groupA = TabGroup(name: "Work")
        let groupB = TabGroup(name: "Personal")
        let ungrouped = Tab(title: "Apple", url: URL(string: "https://apple.com")!)
        let workTab = Tab(title: "Swift", url: URL(string: "https://swift.org")!, groupId: groupA.id)
        let personalTab = Tab(title: "GitHub", url: URL(string: "https://github.com")!, groupId: groupB.id)
        let allTabs = [ungrouped, workTab, personalTab]

        let ungroupedVisible = PhoneTabListFilter.tabs(
            allTabs,
            inGroup: nil,
            query: "",
            displayTitle: \.title
        )
        XCTAssertEqual(ungroupedVisible.map(\.id), [ungrouped.id])
        XCTAssertEqual(PhoneTabListFilter.ungroupedCount(in: allTabs), 1)

        let workVisible = PhoneTabListFilter.tabs(
            allTabs,
            inGroup: groupA.id,
            query: "",
            displayTitle: \.title
        )
        XCTAssertEqual(workVisible.map(\.id), [workTab.id])

        let workFiltered = PhoneTabListFilter.tabs(
            allTabs,
            inGroup: groupA.id,
            query: "apple",
            displayTitle: \.title
        )
        XCTAssertTrue(workFiltered.isEmpty)
    }

    func testInitialGroupIdFollowsCurrentTabGroupWhenPresent() {
        let group = TabGroup(name: "Work")
        let groupedTab = Tab(title: "Grouped", groupId: group.id)
        let ungroupedTab = Tab(title: "Ungrouped")
        let staleGroupedTab = Tab(title: "Stale", groupId: UUID())

        XCTAssertEqual(
            PhoneTabListFilter.initialGroupId(for: groupedTab, groups: [group]),
            group.id
        )
        XCTAssertNil(PhoneTabListFilter.initialGroupId(for: ungroupedTab, groups: [group]))
        XCTAssertNil(PhoneTabListFilter.initialGroupId(for: staleGroupedTab, groups: [group]))
        XCTAssertNil(PhoneTabListFilter.initialGroupId(for: nil, groups: [group]))
    }

    @MainActor
    func testAddNewTabInGroupAssignsAndPersistsGroupImmediately() throws {
        let defaults = UserDefaults.standard
        let originalTabs = defaults.data(forKey: "persistedTabs")
        let originalGroups = defaults.data(forKey: "persistedTabGroups")
        defer {
            defaults.set(originalTabs, forKey: "persistedTabs")
            defaults.set(originalGroups, forKey: "persistedTabGroups")
        }

        let viewModel = BrowserViewModel()
        let ungroupedBefore = PhoneTabListFilter.ungroupedCount(in: viewModel.tabs)
        let group = viewModel.createGroup(name: "Research")

        let createdTab = viewModel.addNewTab(groupId: group.id)

        XCTAssertEqual(createdTab.groupId, group.id)
        XCTAssertEqual(viewModel.tabs.first(where: { $0.id == createdTab.id })?.groupId, group.id)
        XCTAssertEqual(PhoneTabListFilter.ungroupedCount(in: viewModel.tabs), ungroupedBefore)
        XCTAssertEqual(
            PhoneTabListFilter.tabs(viewModel.tabs, inGroup: group.id, query: "", displayTitle: \.title).map(\.id),
            [createdTab.id]
        )
        XCTAssertEqual(
            PhoneTabListFilter.initialGroupId(for: viewModel.currentTab, groups: viewModel.tabGroups),
            group.id
        )

        let persistedData = try XCTUnwrap(defaults.data(forKey: "persistedTabs"))
        let persistedTabs = try JSONDecoder().decode([PersistedTab].self, from: persistedData)
        XCTAssertEqual(persistedTabs.first(where: { $0.id == createdTab.id })?.groupId, group.id)

        let unknownGroupTab = viewModel.addNewTab(groupId: UUID())
        XCTAssertNil(unknownGroupTab.groupId)
    }

    @MainActor
    func testOpenHistoryEntryInNewTabPreservesTargetGroup() {
        let defaults = UserDefaults.standard
        let originalTabs = defaults.data(forKey: "persistedTabs")
        let originalGroups = defaults.data(forKey: "persistedTabGroups")
        defer {
            defaults.set(originalTabs, forKey: "persistedTabs")
            defaults.set(originalGroups, forKey: "persistedTabGroups")
        }

        let viewModel = BrowserViewModel()
        let group = viewModel.createGroup(name: "Reading")
        let url = URL(string: "https://example.com/article")!

        let route = viewModel.openHistoryEntry(url, inNewTab: true, groupId: group.id)

        XCTAssertEqual(route, .web(url))
        XCTAssertEqual(viewModel.currentTab?.groupId, group.id)
        XCTAssertEqual(
            PhoneTabListFilter.tabs(viewModel.tabs, inGroup: group.id, query: "", displayTitle: \.title).map(\.id),
            [viewModel.currentTab?.id].compactMap { $0 }
        )
    }

    @MainActor
    func testLocalPackageOpenInNewTabAndDuplicatePreserveAndValidateGroup() throws {
        let defaults = UserDefaults.standard
        let originalTabs = defaults.data(forKey: "persistedTabs")
        let originalGroups = defaults.data(forKey: "persistedTabGroups")
        let fixture = try Self.makeLocalGuestFixture(prefix: "grouped-local-package")
        defer {
            try? FileManager.default.removeItem(at: fixture.root)
            defaults.set(originalTabs, forKey: "persistedTabs")
            defaults.set(originalGroups, forKey: "persistedTabGroups")
        }

        let viewModel = BrowserViewModel(historyVisitRecorder: { _ in })
        let ungroupedBefore = PhoneTabListFilter.ungroupedCount(in: viewModel.tabs)
        let group = viewModel.createGroup(name: "Local Packages")

        let route = viewModel.openHistoryEntry(fixture.archiveURL, inNewTab: true, groupId: group.id)
        XCTAssertEqual(route, .localPackage(fixture.archiveURL.standardizedFileURL))

        let openedTab = try XCTUnwrap(viewModel.currentTab)
        XCTAssertEqual(openedTab.groupId, group.id)
        XCTAssertEqual(openedTab.url, fixture.archiveURL.standardizedFileURL)
        XCTAssertEqual(PhoneTabListFilter.ungroupedCount(in: viewModel.tabs), ungroupedBefore)
        XCTAssertEqual(
            PhoneTabListFilter.initialGroupId(for: viewModel.currentTab, groups: viewModel.tabGroups),
            group.id
        )

        let persistedData = try XCTUnwrap(defaults.data(forKey: "persistedTabs"))
        let persistedTabs = try JSONDecoder().decode([PersistedTab].self, from: persistedData)
        XCTAssertEqual(persistedTabs.first(where: { $0.id == openedTab.id })?.groupId, group.id)

        let duplicatedTab = try XCTUnwrap(viewModel.duplicateTab(openedTab))
        XCTAssertNotEqual(duplicatedTab.id, openedTab.id)
        XCTAssertEqual(duplicatedTab.groupId, group.id)
        XCTAssertEqual(PhoneTabListFilter.ungroupedCount(in: viewModel.tabs), ungroupedBefore)
        XCTAssertEqual(
            PhoneTabListFilter.tabs(viewModel.tabs, inGroup: group.id, query: "", displayTitle: \.title).map(\.id),
            [openedTab.id, duplicatedTab.id]
        )

        _ = viewModel.openHistoryEntry(fixture.archiveURL, inNewTab: true, groupId: UUID())
        let staleGroupTab = try XCTUnwrap(viewModel.currentTab)
        XCTAssertNotEqual(staleGroupTab.id, duplicatedTab.id)
        XCTAssertNil(staleGroupTab.groupId)
    }

    @MainActor
    func testLocalDirectoryOpenInNewTabAndDuplicatePreserveAndValidateGroup() async throws {
        let defaults = UserDefaults.standard
        let originalTabs = defaults.data(forKey: "persistedTabs")
        let originalGroups = defaults.data(forKey: "persistedTabGroups")
        let fixture = try Self.makeLocalGuestFixture(prefix: "grouped-local-directory")
        defer {
            try? FileManager.default.removeItem(at: fixture.root)
            defaults.set(originalTabs, forKey: "persistedTabs")
            defaults.set(originalGroups, forKey: "persistedTabGroups")
        }

        let viewModel = BrowserViewModel(historyVisitRecorder: { _ in })
        let ungroupedBefore = PhoneTabListFilter.ungroupedCount(in: viewModel.tabs)
        let group = viewModel.createGroup(name: "Dev Guests")

        let route = viewModel.openHistoryEntry(fixture.directoryURL, inNewTab: true, groupId: group.id)
        XCTAssertEqual(route, .localDirectory(fixture.directoryURL.standardizedFileURL))
        await Self.flushMainQueue()

        let openedTab = try XCTUnwrap(viewModel.currentTab)
        XCTAssertEqual(openedTab.groupId, group.id)
        XCTAssertEqual(openedTab.url, fixture.directoryURL)
        XCTAssertEqual(PhoneTabListFilter.ungroupedCount(in: viewModel.tabs), ungroupedBefore)
        XCTAssertEqual(
            PhoneTabListFilter.initialGroupId(for: viewModel.currentTab, groups: viewModel.tabGroups),
            group.id
        )

        let persistedData = try XCTUnwrap(defaults.data(forKey: "persistedTabs"))
        let persistedTabs = try JSONDecoder().decode([PersistedTab].self, from: persistedData)
        XCTAssertEqual(persistedTabs.first(where: { $0.id == openedTab.id })?.groupId, group.id)

        _ = viewModel.duplicateTab(openedTab)
        await Self.flushMainQueue()

        let duplicatedTab = try XCTUnwrap(viewModel.currentTab)
        XCTAssertNotEqual(duplicatedTab.id, openedTab.id)
        XCTAssertEqual(duplicatedTab.groupId, group.id)
        XCTAssertEqual(PhoneTabListFilter.ungroupedCount(in: viewModel.tabs), ungroupedBefore)
        XCTAssertEqual(
            PhoneTabListFilter.tabs(viewModel.tabs, inGroup: group.id, query: "", displayTitle: \.title).map(\.id),
            [openedTab.id, duplicatedTab.id]
        )

        // Validate against tabGroups at tab creation time: if the target group
        // disappears before the queued directory append runs, fall back to nil.
        let transientGroup = viewModel.createGroup(name: "Transient")
        _ = viewModel.openHistoryEntry(fixture.directoryURL, inNewTab: true, groupId: transientGroup.id)
        viewModel.deleteGroup(groupId: transientGroup.id)
        await Self.flushMainQueue()

        let fallbackTab = try XCTUnwrap(viewModel.currentTab)
        XCTAssertNotEqual(fallbackTab.id, duplicatedTab.id)
        XCTAssertNil(fallbackTab.groupId)
    }

    private static func flushMainQueue() async {
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async { continuation.resume() }
        }
    }

    private static func makeLocalGuestFixture(
        prefix: String
    ) throws -> (root: URL, directoryURL: URL, archiveURL: URL) {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("\(prefix)-\(UUID().uuidString)", isDirectory: true)
        let directoryURL = root.appendingPathComponent("FixtureGuest", isDirectory: true)
        try FileManager.default.createDirectory(
            at: directoryURL.appendingPathComponent("workload", isDirectory: true),
            withIntermediateDirectories: true
        )

        let guestData = Data("globalThis.groupedLocalGuestFixture = true;\n".utf8)
        let capabilitiesData = Data("""
            {"schemaVersion":1,"guestEntry":"workload/guest.js","keelApi":"1.0","imports":[],"hostModules":{}}
            """.utf8)
        try guestData.write(to: directoryURL.appendingPathComponent("workload/guest.js"))
        try capabilitiesData.write(to: directoryURL.appendingPathComponent("workload/capabilities.json"))

        func sha256Hex(_ data: Data) -> String {
            SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
        }

        let manifest = """
            format = "actr-package/2"

            [actr]
            publisher = "dev"
            name = "grouped-local-guest"
            version = "1.0.0"

            [workload]
            profile = "keel.guest/1"
            entry = "workload/guest.js"

            [workload.keel]
            runtime = "js"
            guest-api = "keel.guest/1"
            capabilities = "workload/capabilities.json"

            [host]
            profile = "actr.host/1"
            api = "^1"
            required-capabilities = []

            [signature]
            algorithm = "ed25519"
            key-id = "actr-pub-0000000000000000"

            [[files]]
            path = "workload/guest.js"
            role = "workload"
            media-type = "text/javascript"
            size = \(guestData.count)
            sha256 = "\(sha256Hex(guestData))"

            [[files]]
            path = "workload/capabilities.json"
            role = "profile"
            media-type = "application/json"
            size = \(capabilitiesData.count)
            sha256 = "\(sha256Hex(capabilitiesData))"
            """
        try manifest.write(
            to: directoryURL.appendingPathComponent("manifest.toml"),
            atomically: true,
            encoding: .utf8
        )

        let archiveURL = root.appendingPathComponent("FixtureGuest.actr")
        try FileManager.default.zipItem(
            at: directoryURL,
            to: archiveURL,
            shouldKeepParent: false
        )
        return (root, directoryURL, archiveURL)
    }

    @MainActor
    func testOpeningItemsFromAboutHistoryAndBookmarksKeepsSourceTabGroup() throws {
        let defaults = UserDefaults.standard
        let originalTabs = defaults.data(forKey: "persistedTabs")
        let originalGroups = defaults.data(forKey: "persistedTabGroups")
        let bookmarkAddress = "https://grouped-library-\(UUID().uuidString.lowercased()).example/bookmarked"
        defer {
            _ = BrowserDataRepository.shared.deleteBookmark(address: bookmarkAddress)
            BrowserViewModel.refreshBookmarksInAllWindows()
            defaults.set(originalTabs, forKey: "persistedTabs")
            defaults.set(originalGroups, forKey: "persistedTabGroups")
        }

        let viewModel = BrowserViewModel()
        let ungroupedBefore = PhoneTabListFilter.ungroupedCount(in: viewModel.tabs)
        let groupA = viewModel.createGroup(name: "Study")
        let groupB = viewModel.createGroup(name: "Work")

        // 1. Navigate a group-A tab to about:history and open a history entry.
        let historySourceTab = viewModel.addNewTab(groupId: groupA.id)
        viewModel.submitAddress("about:history")
        XCTAssertEqual(viewModel.currentTab?.id, historySourceTab.id)
        XCTAssertEqual(viewModel.currentTab?.groupId, groupA.id)

        let historyURL = URL(string: "https://example.com/from-history")!
        viewModel.openHistoryItemFromLibrary(tabId: historySourceTab.id, url: historyURL)

        let openedFromHistory = try XCTUnwrap(viewModel.currentTab)
        XCTAssertNotEqual(openedFromHistory.id, historySourceTab.id)
        XCTAssertEqual(openedFromHistory.url, historyURL)
        XCTAssertEqual(openedFromHistory.groupId, groupA.id)

        // 2. Opening History via openSystemTab from group B must not cross over
        //    into group A's about:history tab.
        _ = viewModel.addNewTab(groupId: groupB.id)
        let groupBHistoryTab = viewModel.openSystemTab(.history)
        XCTAssertNotEqual(groupBHistoryTab.id, historySourceTab.id)
        XCTAssertEqual(groupBHistoryTab.groupId, groupB.id)
        XCTAssertEqual(viewModel.openSystemTab(.history).id, groupBHistoryTab.id)

        // When group B's History tab (the second History tab in `tabs`) is the
        // visible tab, `reloadVisibleHistorySystemTabs` must still detect the
        // window and reload only the visible History tab.
        let groupAHistoryNonce = try XCTUnwrap(
            viewModel.tabs.first(where: { $0.id == historySourceTab.id })?.reloadNonce
        )
        let groupBHistoryNonce = try XCTUnwrap(
            viewModel.tabs.first(where: { $0.id == groupBHistoryTab.id })?.reloadNonce
        )
        BrowserViewModel.reloadVisibleHistorySystemTabs()
        XCTAssertEqual(
            viewModel.tabs.first(where: { $0.id == groupBHistoryTab.id })?.reloadNonce,
            groupBHistoryNonce &+ 1
        )
        XCTAssertEqual(
            viewModel.tabs.first(where: { $0.id == historySourceTab.id })?.reloadNonce,
            groupAHistoryNonce
        )

        let groupBHistoryURL = URL(string: "https://example.com/from-group-b-history")!
        viewModel.openHistoryItemFromLibrary(tabId: groupBHistoryTab.id, url: groupBHistoryURL)
        XCTAssertEqual(viewModel.currentTab?.groupId, groupB.id)

        // 3. Navigate a group-A tab to about:bookmarks and open a bookmark entry.
        let bookmarkSourceTab = viewModel.addNewTab(groupId: groupA.id)
        viewModel.submitAddress("about:bookmarks")
        XCTAssertTrue(
            viewModel.setBookmark(
                title: "Grouped Bookmark",
                address: bookmarkAddress,
                favicon: nil,
                bookmarked: true
            )
        )
        let bookmark = try XCTUnwrap(viewModel.bookmarks.first(where: { $0.address == bookmarkAddress }))

        viewModel.openBookmarkFromLibrary(tabId: bookmarkSourceTab.id, bookmarkId: bookmark.id)

        let openedFromBookmark = try XCTUnwrap(viewModel.currentTab)
        XCTAssertNotEqual(openedFromBookmark.id, bookmarkSourceTab.id)
        XCTAssertEqual(openedFromBookmark.url?.absoluteString, bookmarkAddress)
        XCTAssertEqual(openedFromBookmark.groupId, groupA.id)
        XCTAssertEqual(PhoneTabListFilter.ungroupedCount(in: viewModel.tabs), ungroupedBefore)
    }
}
