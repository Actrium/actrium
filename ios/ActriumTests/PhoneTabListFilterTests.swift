import XCTest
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
}
