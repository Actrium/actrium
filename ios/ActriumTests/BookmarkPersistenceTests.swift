import XCTest
import ActriumCore
@testable import Actrium

@MainActor
final class BookmarkPersistenceTests: XCTestCase {
    func testClosingBookmarkedTabKeepsBookmark() {
        let address = uniqueBookmarkAddress()
        defer { removeBookmark(address) }

        let tab = Tab(title: "Bookmark test", url: URL(string: address)!)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertTrue(viewModel.setBookmark(true, for: tab.id))
        XCTAssertTrue(viewModel.bookmarks.contains { sameAddress($0.address, address) })

        viewModel.closeTab(id: tab.id)

        XCTAssertTrue(viewModel.tabs.isEmpty)
        // Reload from storage after the close: the bookmark is URL-keyed and
        // must not depend on the tab still existing.
        viewModel.refreshBookmarks()
        XCTAssertTrue(
            viewModel.bookmarks.contains { sameAddress($0.address, address) },
            "Closing a tab must not delete its URL-keyed bookmark"
        )
        XCTAssertTrue(
            BrowserDataRepository.shared.loadBookmarks().contains { sameAddress($0.address, address) },
            "The bookmark must still be in storage after the tab is closed"
        )
    }

    func testUnbookmarkingRemovesBookmarkByAddress() {
        let address = uniqueBookmarkAddress()
        defer { removeBookmark(address) }

        let tab = Tab(title: "Bookmark test", url: URL(string: address)!)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertTrue(viewModel.setBookmark(true, for: tab.id))
        XCTAssertTrue(viewModel.setBookmark(false, for: tab.id))
        XCTAssertFalse(viewModel.bookmarks.contains { sameAddress($0.address, address) })
        XCTAssertFalse(viewModel.tabs.first?.isBookmarked ?? true)
    }

    func testNavigatingAwayClearsStarButKeepsBookmark() {
        let addressA = uniqueBookmarkAddress()
        let addressB = uniqueBookmarkAddress()
        defer {
            removeBookmark(addressA)
            removeBookmark(addressB)
        }

        let tab = Tab(title: "Page A", url: URL(string: addressA)!)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertTrue(viewModel.setBookmark(true, for: tab.id))

        // Navigate the same tab to a different page. The tab keeps its UUID but
        // its address changes, so the star must follow the address, and the
        // ordinary tab save must not insert the new page into Favorites.
        viewModel.submitAddress(addressB)

        XCTAssertEqual(viewModel.tabs.first?.url?.absoluteString, addressB)
        XCTAssertFalse(viewModel.tabs.first?.isBookmarked ?? true)
        XCTAssertTrue(viewModel.bookmarks.contains { sameAddress($0.address, addressA) })
        XCTAssertFalse(
            BrowserDataRepository.shared.loadBookmarks().contains { sameAddress($0.address, addressB) },
            "Navigating away must not create a bookmark for the new address"
        )
    }

    func testReopeningFavoriteRestoresStar() {
        let address = uniqueBookmarkAddress()
        defer { removeBookmark(address) }

        let tab = Tab(title: "Favorite", url: URL(string: address)!)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertTrue(viewModel.setBookmark(true, for: tab.id))
        viewModel.closeTab(id: tab.id)
        XCTAssertTrue(viewModel.tabs.isEmpty)

        guard let bookmark = BrowserDataRepository.shared.loadBookmarks()
            .first(where: { sameAddress($0.address, address) }) else {
            return XCTFail("Bookmark should survive the tab closing")
        }

        let reopened = viewModel.openBookmark(bookmark)

        XCTAssertNotNil(reopened)
        XCTAssertTrue(
            viewModel.tabs.first(where: { $0.id == reopened?.id })?.isBookmarked == true,
            "Reopening a favorite must restore the star for its URL"
        )
    }

    func testOpenBookmarkReusesOnlyExactAddressMatch() {
        let token = UUID().uuidString.lowercased()
        let upperHost = "https://BOOKMARK-\(token).example/Docs"
        let lowerHost = "https://bookmark-\(token).example/Docs"
        let existing = Tab(title: "Upper host", url: URL(string: upperHost)!)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [existing]
        viewModel.currentTabId = existing.id
        viewModel.tabSlotPositions[existing.id] = 0

        let exact = AppleBrowserBookmarkItem(
            title: "Upper host",
            address: upperHost,
            createdAtUnixSeconds: 0
        )
        XCTAssertEqual(viewModel.openBookmark(exact)?.id, existing.id)
        XCTAssertEqual(viewModel.tabs.count, 1)

        let casingVariant = AppleBrowserBookmarkItem(
            title: "Lower host",
            address: lowerHost,
            createdAtUnixSeconds: 0
        )
        let opened = viewModel.openBookmark(casingVariant)
        XCTAssertNotNil(opened)
        XCTAssertNotEqual(opened?.id, existing.id)
        XCTAssertEqual(opened?.url?.absoluteString, lowerHost)
        XCTAssertEqual(viewModel.tabs.count, 2)
    }

    func testCommittedURLChangeReconcilesStar() {
        let addressA = uniqueBookmarkAddress()
        let addressB = uniqueBookmarkAddress()
        defer {
            removeBookmark(addressA)
            removeBookmark(addressB)
        }

        let tab = Tab(title: "Page A", url: URL(string: addressA)!)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertTrue(viewModel.setBookmark(true, for: tab.id))
        XCTAssertTrue(viewModel.tabs.first?.isBookmarked ?? false)

        // A redirect or clicked link commits a different address through the
        // WKWebView URL callback; the star must clear without a full reload.
        viewModel.handleWebURLChanged(tabId: tab.id, url: URL(string: addressB)!)
        XCTAssertEqual(viewModel.tabs.first?.url?.absoluteString, addressB)
        XCTAssertFalse(
            viewModel.tabs.first?.isBookmarked ?? true,
            "Committing an unbookmarked URL must clear the star"
        )

        // Committing the bookmarked page again (back/forward) must relight it.
        let finished = viewModel.handleWebNavigationFinished(
            tabId: tab.id,
            url: URL(string: addressA)!,
            title: "Page A"
        )
        XCTAssertNotNil(finished)
        XCTAssertEqual(viewModel.tabs.first?.url?.absoluteString, addressA)
        XCTAssertTrue(
            viewModel.tabs.first?.isBookmarked ?? false,
            "Committing a bookmarked URL must fill the star"
        )
    }

    func testBookmarkIdentityPreservesPathCase() {
        let base = uniqueBookmarkAddress()
        let lower = base + "/docs"
        let upper = base + "/Docs"
        defer {
            removeBookmark(lower)
            removeBookmark(upper)
        }

        XCTAssertTrue(setBookmark(lower))
        XCTAssertTrue(setBookmark(upper))

        let stored = BrowserDataRepository.shared.loadBookmarks()
        XCTAssertTrue(
            stored.contains { sameAddress($0.address, lower) },
            "The lower-case path entry must exist"
        )
        XCTAssertTrue(
            stored.contains { sameAddress($0.address, upper) },
            "The upper-case path entry must be stored separately, not folded into the lower-case one"
        )
    }

    func testUnstarringOneCaseVariantKeepsTheOther() {
        let base = uniqueBookmarkAddress()
        let lower = base + "/docs"
        let upper = base + "/Docs"
        defer {
            removeBookmark(lower)
            removeBookmark(upper)
        }

        XCTAssertTrue(setBookmark(lower))
        XCTAssertTrue(setBookmark(upper))

        XCTAssertTrue(removeBookmark(upper), "Unstarring the upper-case entry must delete exactly that row")

        let stored = BrowserDataRepository.shared.loadBookmarks()
        XCTAssertTrue(
            stored.contains { sameAddress($0.address, lower) },
            "Deleting /Docs must not also delete the distinctly-cased /docs entry"
        )
        XCTAssertFalse(
            stored.contains { sameAddress($0.address, upper) },
            "The unstarred /Docs entry must be gone"
        )
    }

    func testDeleteBookmarkRowsDeletesEveryExactDuplicateByID() {
        let token = UUID().uuidString.lowercased()
        let target = "https://bookmark-\(token).example/page/Docs"
        let duplicates = [legacyItem(target), legacyItem(target)]
        let variants = [
            legacyItem("https://BOOKMARK-\(token).example/page/Docs"),
            legacyItem("https://bookmark-\(token).example/page/docs"),
        ]
        var deletedIDs: [String] = []

        let succeeded = BrowserDataRepository.deleteBookmarkRows(
            matching: target,
            in: duplicates + variants,
            delete: { id in
                deletedIDs.append(id)
                return true
            }
        )

        XCTAssertTrue(succeeded)
        XCTAssertEqual(deletedIDs.count, 2)
        XCTAssertEqual(Set(deletedIDs), Set(duplicates.map { $0.id }))
    }

    func testUnstarringKeepsHostAndPathCaseVariants() {
        let token = UUID().uuidString.lowercased()
        let host = "bookmark-\(token).example"
        let target = "https://\(host)/page/Docs"
        let upperHost = "https://\(host.uppercased())/page/Docs"
        // Host-only and path-only casing variants are distinct bookmarks.
        let distinct = "https://\(host)/page/docs"
        let repository = BrowserDataRepository.shared
        defer {
            removeBookmark(target)
            removeBookmark(upperHost)
            removeBookmark(distinct)
        }

        XCTAssertTrue(repository.upsertBookmarkRowForTesting(legacyItem(target)))
        XCTAssertTrue(setBookmark(upperHost))
        XCTAssertTrue(setBookmark(distinct))
        XCTAssertEqual(
            repository.loadBookmarks().filter { sameAddress($0.address, target) }.count,
            1,
            "The exact-address row must exist before the unstar"
        )

        XCTAssertTrue(removeBookmark(target))

        let stored = repository.loadBookmarks()
        XCTAssertFalse(
            stored.contains { sameAddress($0.address, target) },
            "A single unstar must remove every row for the exact URL"
        )
        XCTAssertTrue(
            stored.contains { sameAddress($0.address, upperHost) },
            "A host-only casing variant is another bookmark and must remain"
        )
        XCTAssertTrue(
            stored.contains { sameAddress($0.address, distinct) },
            "A distinct path case must survive the unstar"
        )
    }

    func testUnstarringFindsLegacyDuplicateBeyondTheReadLimit() {
        let token = UUID().uuidString.lowercased()
        let targetHost = "bookmark-\(token).example"
        let target = "https://\(targetHost)/Docs"
        let fillerHost = "filler-\(token).example"
        let repository = BrowserDataRepository.shared
        let now = Int64(Date().timeIntervalSince1970)

        var fillers: [String] = []
        defer {
            removeBookmark(target)
            for filler in fillers { removeBookmark(filler) }
        }

        // A legacy duplicate older than the newest page of bookmarks. The UI
        // reads at most 500 rows, so a delete that looks only at that page
        // never sees this row and leaves it to re-star the page.
        let oldDuplicate = AppleBrowserBookmarkItem(
            id: UUID().uuidString,
            title: "Legacy",
            address: target,
            createdAtUnixSeconds: now - 10_000
        )
        XCTAssertTrue(repository.upsertBookmarkRowForTesting(oldDuplicate))

        // 500 newer rows fill the recency window and push the duplicate past it.
        for index in 0..<500 {
            let address = "https://\(fillerHost)/\(index)"
            fillers.append(address)
            XCTAssertTrue(
                repository.upsertBookmarkRowForTesting(
                    AppleBrowserBookmarkItem(
                        title: "Filler",
                        address: address,
                        createdAtUnixSeconds: now + Int64(index)
                    )
                )
            )
        }
        XCTAssertEqual(
            repository.loadBookmarks().filter { sameAddress($0.address, target) }.count,
            0,
            "The duplicate must sit outside the newest page before the unstar"
        )

        XCTAssertTrue(
            removeBookmark(target),
            "Unstar must find the duplicate even though it is outside the newest 500 rows"
        )
        XCTAssertFalse(
            repository.loadAllBookmarksForTesting().contains { sameAddress($0.address, target) },
            "No row for the exact URL may survive an unstar"
        )
    }

    func testStarReflectsBookmarkBeyondTheReadLimit() {
        let token = UUID().uuidString.lowercased()
        let targetHost = "bookmark-\(token).example"
        let target = "https://\(targetHost)/page"
        let fillerHost = "filler-\(token).example"
        let repository = BrowserDataRepository.shared
        let now = Int64(Date().timeIntervalSince1970)

        var fillers: [String] = []
        defer {
            removeBookmark(target)
            for filler in fillers { removeBookmark(filler) }
        }

        // An existing bookmark older than the newest page of Favorites.
        XCTAssertTrue(
            repository.upsertBookmarkRowForTesting(
                AppleBrowserBookmarkItem(
                    title: "Old favorite",
                    address: target,
                    createdAtUnixSeconds: now - 10_000
                )
            )
        )
        // 500 newer rows fill the recency window and push it past the page.
        for index in 0..<500 {
            let address = "https://\(fillerHost)/\(index)"
            fillers.append(address)
            XCTAssertTrue(
                repository.upsertBookmarkRowForTesting(
                    AppleBrowserBookmarkItem(
                        title: "Filler",
                        address: address,
                        createdAtUnixSeconds: now + Int64(index)
                    )
                )
            )
        }
        XCTAssertEqual(
            repository.loadBookmarks().filter { sameAddress($0.address, target) }.count,
            0,
            "The bookmark must sit outside the newest page before visiting"
        )

        // Visiting the saved URL must show the filled star even though the row
        // is not in the rendered Favorites page.
        let tab = Tab(title: "Old favorite", url: URL(string: target)!)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0
        viewModel.refreshBookmarks()

        XCTAssertTrue(
            viewModel.tabs.first?.isBookmarked == true,
            "A bookmark outside the newest page must still light the tab star"
        )

        XCTAssertTrue(viewModel.setBookmark(false, for: tab.id))
        XCTAssertFalse(viewModel.tabs.first?.isBookmarked ?? true)
        XCTAssertFalse(
            repository.loadAllBookmarksForTesting().contains { sameAddress($0.address, target) },
            "The tab must be able to unstar a bookmark outside the rendered page"
        )
    }

    func testBackfillCreatesNewRowWhenAddressCasingDiffers() {
        let tabId = UUID()
        let legacyAddress = "https://EXAMPLE.test/Docs"
        let tabAddress = "https://example.test/Docs"
        let tab = Tab(
            id: tabId,
            title: "Docs",
            url: URL(string: tabAddress),
            isBookmarked: true
        )
        // A casing-only match is not an exact bookmark identity, so migration
        // must create a new row instead of reusing the legacy row's id.
        let legacy = AppleBrowserBookmarkItem(
            id: tabId.uuidString,
            title: "Docs",
            address: legacyAddress,
            createdAtUnixSeconds: 1
        )

        let plan = BrowserDataRepository.shared.bookmarkBackfillPlan(
            for: [tab],
            existing: [legacy],
            now: 2
        )

        XCTAssertEqual(plan.count, 1)
        XCTAssertNotEqual(plan.first?.id, tabId.uuidString)
        XCTAssertEqual(plan.first?.address, tabAddress)
        XCTAssertEqual(plan.first?.createdAtUnixSeconds, 2)
    }

    func testUnsupportedSchemeIsNotBookmarkable() {
        let realmURL = URL(string: "actr://realm-\(UUID().uuidString.lowercased()).example")!
        let tab = Tab(title: "Realm", url: realmURL)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertFalse(tab.supportsBookmark)
        XCTAssertFalse(viewModel.setBookmark(true, for: tab.id))
        XCTAssertFalse(viewModel.toggleBookmark(for: tab.id))
        XCTAssertFalse(viewModel.tabs.first?.isBookmarked ?? true)
    }

    // MARK: - Helpers

    private func uniqueBookmarkAddress() -> String {
        "https://bookmark-\(UUID().uuidString.lowercased()).example/page"
    }

    private func legacyItem(_ address: String) -> AppleBrowserBookmarkItem {
        AppleBrowserBookmarkItem(
            title: "Legacy",
            address: address,
            createdAtUnixSeconds: Int64(Date().timeIntervalSince1970)
        )
    }

    private func setBookmark(_ address: String) -> Bool {
        BrowserDataRepository.shared.setBookmark(
            title: "Bookmark test",
            address: address,
            favicon: nil,
            bookmarked: true
        )
    }

    private func sameAddress(_ lhs: String, _ rhs: String) -> Bool {
        lhs == rhs
    }

    @discardableResult
    private func removeBookmark(_ address: String) -> Bool {
        BrowserDataRepository.shared.setBookmark(
            title: "",
            address: address,
            favicon: nil,
            bookmarked: false
        )
    }
}
