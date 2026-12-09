import XCTest
@testable import Actrium

@MainActor
final class BookmarkPersistenceTests: XCTestCase {
    func testClosingBookmarkedTabKeepsBookmark() {
        let address = uniqueBookmarkAddress()
        defer { removeBookmark(address) }

        let url = URL(string: address)!
        let tab = Tab(title: "Bookmark test", url: url)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertTrue(viewModel.setBookmark(true, for: tab.id))
        XCTAssertTrue(viewModel.bookmarks.contains { sameAddress($0.address, address) })

        viewModel.closeTab(id: tab.id)

        XCTAssertTrue(viewModel.tabs.isEmpty)
        XCTAssertTrue(
            viewModel.bookmarks.contains { sameAddress($0.address, address) },
            "Closing a tab must not delete its URL-keyed bookmark"
        )
    }

    func testUnbookmarkingRemovesBookmarkByAddress() {
        let address = uniqueBookmarkAddress()
        defer { removeBookmark(address) }

        let url = URL(string: address)!
        let tab = Tab(title: "Bookmark test", url: url)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertTrue(viewModel.setBookmark(true, for: tab.id))
        XCTAssertTrue(viewModel.setBookmark(false, for: tab.id))
        XCTAssertFalse(viewModel.bookmarks.contains { sameAddress($0.address, address) })
        XCTAssertFalse(viewModel.tabs.first?.isBookmarked ?? true)
    }

    // MARK: - Helpers

    private func uniqueBookmarkAddress() -> String {
        "https://bookmark-\(UUID().uuidString.lowercased()).example/page"
    }

    private func sameAddress(_ lhs: String, _ rhs: String) -> Bool {
        lhs.caseInsensitiveCompare(rhs) == .orderedSame
    }

    private func removeBookmark(_ address: String) {
        _ = BrowserDataRepository.shared.setBookmark(
            title: "",
            address: address,
            favicon: nil,
            bookmarked: false
        )
    }
}
