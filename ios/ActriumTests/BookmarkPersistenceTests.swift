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

    func testOpenBookmarkUsesSyncIdentityButPreservesPathCase() {
        let token = UUID().uuidString.lowercased()
        let upperHost = "https://BOOKMARK-\(token).example/Docs"
        let lowerHost = "https://bookmark-\(token).example/Docs"
        let existing = Tab(title: "Upper host", url: URL(string: upperHost)!)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [existing]
        viewModel.currentTabId = existing.id
        viewModel.tabSlotPositions[existing.id] = 0

        for address in [
            upperHost,
            lowerHost,
            "https://bookmark-\(token).example:443/Docs",
        ] {
            let bookmark = AppleBrowserBookmarkItem(
                title: "Docs",
                address: address,
                createdAtUnixSeconds: 0
            )
            XCTAssertEqual(viewModel.openBookmark(bookmark)?.id, existing.id)
            XCTAssertEqual(viewModel.tabs.count, 1)
        }

        let pathVariant = AppleBrowserBookmarkItem(
            title: "Lower path",
            address: "https://bookmark-\(token).example/docs",
            createdAtUnixSeconds: 0
        )
        let opened = viewModel.openBookmark(pathVariant)
        XCTAssertNotEqual(opened?.id, existing.id)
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

    func testBookmarkIdentityMatchesSyncCanonicalization() {
        let token = UUID().uuidString.lowercased()
        let lower = "https://bookmark-\(token).example/Docs"
        let upperHost = "https://BOOKMARK-\(token).example/Docs"
        let defaultPort = "https://BOOKMARK-\(token).example:443/Docs"
        let repository = BrowserDataRepository.shared
        defer {
            removeBookmark(lower)
            removeBookmark(upperHost)
            removeBookmark(defaultPort)
        }

        XCTAssertTrue(setBookmark(lower))
        XCTAssertTrue(setBookmark(upperHost))
        XCTAssertTrue(setBookmark(defaultPort))

        let canonical = BrowserDataRepository.canonicalAddress(lower)
        XCTAssertEqual(BrowserDataRepository.canonicalAddress(upperHost), canonical)
        XCTAssertEqual(BrowserDataRepository.canonicalAddress(defaultPort), canonical)
        XCTAssertEqual(
            repository.loadAllBookmarksForTesting().filter {
                sameAddress($0.address, lower)
            }.count,
            1,
            "Sync-equivalent host and port variants must share one stored identity"
        )
    }

    func testRestarringLegacyBookmarkReusesTombstoneForRemoteApply() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("bookmark-restore-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let source = try AppleBrowserStorageDatabase(
            path: root.appendingPathComponent("source.sqlite").path
        )
        let remote = try AppleBrowserStorageDatabase(
            path: root.appendingPathComponent("remote.sqlite").path
        )
        let repository = BrowserDataRepository(database: source)
        let token = UUID().uuidString.lowercased()
        let address = "https://bookmark-\(token).example/Docs"
        let legacy = AppleBrowserBookmarkItem(
            id: UUID().uuidString,
            title: "Legacy",
            address: "https://BOOKMARK-\(token.uppercased()).example:443/Docs",
            createdAtUnixSeconds: 100,
            updatedAtUnixSeconds: 100
        )
        XCTAssertTrue(source.upsertBookmarkItem(legacy))

        // Seed the receiving device with the legacy row's original stable id.
        let seedResult = try applyRemoteBatch(
            source.exportDirtySyncBatch(deviceId: "source", generatedAtUnixSeconds: 101),
            to: remote
        )
        XCTAssertEqual(seedResult["failedCount"] as? Int, 0, "Seed apply failed: \(seedResult)")

        XCTAssertTrue(repository.setBookmark(title: "", address: address, favicon: nil, bookmarked: false))
        XCTAssertTrue(repository.setBookmark(title: "Restored", address: address, favicon: nil, bookmarked: true))

        let restored = source.loadAllBookmarks().filter { sameAddress($0.address, address) }
        XCTAssertEqual(restored.count, 1)
        XCTAssertEqual(restored.first?.id, legacy.id)
        XCTAssertEqual(restored.first?.address, legacy.address)

        let applyResult = try applyRemoteBatch(
            source.exportDirtySyncBatch(deviceId: "source", generatedAtUnixSeconds: 103),
            to: remote
        )
        XCTAssertEqual(applyResult["failedCount"] as? Int, 0, "Remote apply failed: \(applyResult)")
        let remoteMatches = remote.loadAllBookmarks().filter { sameAddress($0.address, address) }
        XCTAssertEqual(remoteMatches.count, 1)
        XCTAssertEqual(remoteMatches.first?.id, legacy.id)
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

    func testUnstarringRemovesAllLegacyRowsForTheSameCanonicalURL() {
        let token = UUID().uuidString.lowercased()
        let host = "bookmark-\(token).example"
        let target = "https://\(host)/page/Docs"
        // Legacy rows kept their original host casing under different ids.
        let upperHost = "https://\(host.uppercased())/page/Docs"
        // A path that only differs by case is a different resource.
        let distinct = "https://\(host)/page/docs"
        let repository = BrowserDataRepository.shared
        defer {
            removeBookmark(target)
            removeBookmark(upperHost)
            removeBookmark(distinct)
        }

        XCTAssertTrue(repository.upsertBookmarkRowForTesting(legacyItem(upperHost)))
        XCTAssertTrue(repository.upsertBookmarkRowForTesting(legacyItem(target)))
        XCTAssertTrue(setBookmark(distinct))
        XCTAssertEqual(
            repository.loadBookmarks().filter { sameAddress($0.address, target) }.count,
            2,
            "The two legacy rows must coexist before the unstar"
        )

        XCTAssertTrue(removeBookmark(target))

        let stored = repository.loadBookmarks()
        XCTAssertFalse(
            stored.contains { sameAddress($0.address, target) },
            "A single unstar must remove every row for the canonical URL"
        )
        XCTAssertFalse(
            stored.contains { sameAddress($0.address, upperHost) },
            "The differently-cased host row must be removed too"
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
            address: "https://\(targetHost.uppercased())/Docs",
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
            "No row for the canonical URL may survive an unstar"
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

    func testBackfillReusesLegacyRowWhenAddressCasingDiffers() {
        let tabId = UUID()
        let legacyAddress = "https://EXAMPLE.test/Docs"
        let tab = Tab(
            id: tabId,
            title: "Docs",
            url: URL(string: "https://example.test/Docs"),
            isBookmarked: true
        )
        // Reuse both values so the address-keyed upsert updates the legacy row
        // instead of conflicting on its primary key.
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
        XCTAssertEqual(plan.first?.id, tabId.uuidString)
        XCTAssertEqual(plan.first?.address, legacyAddress)
        XCTAssertEqual(plan.first?.createdAtUnixSeconds, 1)
    }

    func testRealmPageIsBookmarkableInTheLocalStore() {
        let realmAddress = "actr://realm-\(UUID().uuidString.lowercased()).example/k7m2q9xh"
        let realmURL = URL(string: realmAddress)!
        defer { removeLocalBookmark(realmURL) }

        let tab = Tab(title: "Realm", url: realmURL)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertTrue(tab.supportsBookmark)
        XCTAssertTrue(viewModel.setBookmark(true, for: tab.id))
        XCTAssertTrue(viewModel.tabs.first?.isBookmarked ?? false)
        XCTAssertTrue(
            viewModel.bookmarks.contains { $0.address == realmAddress },
            "Realm bookmarks are served from the app-local table"
        )
        XCTAssertNotNil(BookmarkRepository().getBookmark(for: realmURL))

        XCTAssertTrue(viewModel.toggleBookmark(for: tab.id))
        XCTAssertFalse(viewModel.tabs.first?.isBookmarked ?? true)
        XCTAssertNil(BookmarkRepository().getBookmark(for: realmURL))
    }

    func testAboutPageIsNotBookmarkable() {
        let tab = Tab(title: "History", url: URL(string: "about:history")!, systemTabType: .history)
        XCTAssertFalse(tab.supportsBookmark)
    }

    func testUnsupportedSchemeIsNotBookmarkable() {
        let address = "custom://example.com/page"
        let url = URL(string: address)!
        let tab = Tab(title: "Custom", url: url)
        XCTAssertFalse(tab.supportsBookmark)

        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        XCTAssertFalse(viewModel.setBookmark(true, for: tab.id))
        XCTAssertFalse(viewModel.addBookmarkQuietly(for: tab))
        XCTAssertFalse(
            viewModel.setBookmark(title: "Custom", address: address, favicon: nil, bookmarked: true)
        )
        XCTAssertNil(
            BookmarkRepository().getBookmark(for: url),
            "An unsupported scheme has no reopen route and must not reach a store"
        )
    }

    func testBulkAddPreservesExistingWebBookmarkMetadata() {
        let address = uniqueBookmarkAddress()
        defer { removeBookmark(address) }
        XCTAssertTrue(
            BrowserDataRepository.shared.setBookmark(
                title: "Work", address: address, favicon: "star.fill", bookmarked: true
            )
        )

        let viewModel = BrowserViewModel()
        // Two tabs on the same page also cover duplicates within one batch.
        let first = Tab(title: "Page title", url: URL(string: address)!)
        let second = Tab(title: "Another title", url: URL(string: address)!)
        viewModel.tabs = [first, second]

        XCTAssertFalse(viewModel.addBookmarkQuietly(for: first))
        XCTAssertFalse(viewModel.addBookmarkQuietly(for: second))

        let rows = BrowserDataRepository.shared.loadBookmarks()
            .filter { sameAddress($0.address, address) }
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows.first?.title, "Work")
        XCTAssertEqual(rows.first?.favicon, "star.fill")
    }

    // MARK: - Helpers

    private func applyRemoteBatch(
        _ batch: String,
        to database: AppleBrowserStorageDatabase
    ) throws -> [String: Any] {
        let result = database.applyRemoteSyncBatch(batch)
        let data = try XCTUnwrap(result.data(using: .utf8))
        return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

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
        BrowserDataRepository.canonicalAddress(lhs) == BrowserDataRepository.canonicalAddress(rhs)
    }

    private func removeLocalBookmark(_ url: URL) {
        let repository = BookmarkRepository()
        if let bookmark = repository.getBookmark(for: url) {
            repository.delete(id: bookmark.id)
        }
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
