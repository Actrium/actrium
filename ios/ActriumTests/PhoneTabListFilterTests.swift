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
}
