import Foundation
import ActriumCore

private let browserDataLogger = AppLogger.database
private let iOSHistoryBackfillKey = "apple_ios_local_history_backfilled_v1"
private let iOSBookmarkBackfillKey = "apple_ios_bookmarks_backfilled_from_tabs_v1"

private struct BrowserBookmarkCanonicalizationBatch: Decodable {
    struct Result: Decodable {
        let accepted: Bool
        let canonicalAddress: String?
    }

    let results: [Result]
}

final class BrowserDataRepository {
    static let shared = BrowserDataRepository()

    private let database: AppleBrowserStorageDatabase?
    private let syncScheduler: AppleBrowserStorageSyncScheduler?
    private let historyReadLimit = 500
    private let bookmarkReadLimit = 500

    private init() {
        let path = Self.databasePath()
        do {
            let openedDatabase = try AppleBrowserStorageDatabase(path: path) { message in
                browserDataLogger.error("\(message)")
            }
            database = openedDatabase
            let syncCoordinator = AppleBrowserStorageSyncCoordinator(
                client: AppleBrowserStorageSyncClient(database: openedDatabase),
                credentialsProvider: BrowserSyncCredentialsProvider.shared
            )
            syncScheduler = AppleBrowserStorageSyncScheduler(coordinator: syncCoordinator)
            browserDataLogger.notice("Initialized browser storage at: \(path)")
        } catch {
            database = nil
            syncScheduler = nil
            browserDataLogger.error("Failed to open browser storage at: \(path), error: \(String(describing: error))")
        }
    }

    #if DEBUG
    init(database: AppleBrowserStorageDatabase) {
        self.database = database
        syncScheduler = nil
    }
    #endif

    func syncNow() async -> String? {
        await syncScheduler?.runNow()
    }

    func syncStatusJson() async -> String? {
        await syncScheduler?.statusJson()
    }

    func scheduleSyncAfterCredentialChange() async {
        await syncScheduler?.scheduleAfterLocalChange(delaySeconds: 0)
    }

    func cancelPendingSync() async {
        await syncScheduler?.cancelPendingSync()
    }

    func recordVisit(tab: Tab) {
        guard let url = tab.url else { return }
        recordVisit(title: tab.title, url: url, visitedAt: Date())
    }

    func recordVisit(item: HistoryItem) {
        guard let url = item.appURL else { return }
        recordVisit(title: item.title, url: url, visitedAt: Date())
    }

    func loadRecentHistory(limit: Int = 500) -> [HistoryItem] {
        database?.loadRecentHistory(limit: min(max(limit, 0), historyReadLimit)).compactMap(historyItem(from:)) ?? []
    }

    func backfillHistoryIfNeeded(_ items: [HistoryItem]) {
        guard let database, !database.hasMetaFlag(iOSHistoryBackfillKey) else { return }
        let browserItems = items.compactMap(browserHistoryItem(from:))
        guard !browserItems.isEmpty else {
            _ = database.setMetaFlag(iOSHistoryBackfillKey)
            return
        }

        let succeeded = browserItems.allSatisfy { database.upsertHistoryItem($0) }
        if succeeded {
            _ = database.setMetaFlag(iOSHistoryBackfillKey)
            scheduleSyncAfterLocalChange()
            browserDataLogger.notice("Backfilled \(browserItems.count) local history items into browser storage")
        }
    }

    func removeHistory(item: HistoryItem) {
        guard let url = item.appURL, Self.isBrowserPageURL(url) else { return }
        _ = deleteHistory(address: url.absoluteString)
    }

    @discardableResult
    func deleteHistory(address: String) -> Bool {
        guard let url = URL(string: address), Self.isBrowserPageURL(url) else { return false }
        let succeeded = database?.deleteHistory(address: url.absoluteString) == true
        if succeeded {
            scheduleSyncAfterLocalChange()
        }
        return succeeded
    }

    @discardableResult
    func clearHistory() -> Bool {
        let succeeded = database?.clearHistory() == true
        if succeeded {
            scheduleSyncAfterLocalChange()
        }
        return succeeded
    }

    func loadBookmarks(limit: Int = 500) -> [AppleBrowserBookmarkItem] {
        database?.loadRecentBookmarks(limit: min(max(limit, 0), bookmarkReadLimit)) ?? []
    }

    /// Sync-stable canonical addresses of every saved bookmark, used for stars.
    ///
    /// Deliberately unbounded while `loadBookmarks()` stays capped for the
    /// Favorites list: a bookmark outside the newest page must still light the
    /// star, otherwise the tab cannot unstar it.
    func bookmarkedCanonicalAddresses() -> Set<String> {
        let addresses = (database?.loadAllBookmarks() ?? []).map { $0.address }
        return Set(Self.canonicalAddresses(addresses).values)
    }

    func loadBookmarkPayloads(limit: Int = 500) -> [[String: Any]] {
        loadBookmarks(limit: limit).map { item in
            [
                "id": item.id,
                "title": item.title,
                "appURL": item.address,
                "createdAt": Double(item.createdAtUnixSeconds) * 1000,
                "lastUsed": Double(item.updatedAtUnixSeconds) * 1000,
            ]
        }
    }

    /// Use the same canonical identity as browser-storage sync. In particular,
    /// host casing and default ports collapse while path and query casing stay
    /// intact, preventing normalized remote writes from colliding locally.
    static func canonicalAddress(_ url: URL) -> String? {
        canonicalAddress(url.absoluteString)
    }

    static func canonicalAddress(_ address: String) -> String? {
        canonicalAddresses([address])[address]
    }

    static func canonicalAddresses(_ addresses: [String]) -> [String: String] {
        var identities: [String: String] = [:]
        // The shared API accepts bounded batches; chunking keeps the unbounded
        // bookmark lookup intact without reimplementing its URL rules in Swift.
        for start in stride(from: 0, to: addresses.count, by: 500) {
            let chunk = Array(addresses[start..<min(start + 500, addresses.count)])
            guard let inputData = try? JSONEncoder().encode(chunk),
                  let input = String(data: inputData, encoding: .utf8),
                  let outputData = browserStorageCanonicalizeAddressesJson(addressesJson: input)
                      .data(using: .utf8),
                  let batch = try? JSONDecoder().decode(
                      BrowserBookmarkCanonicalizationBatch.self,
                      from: outputData
                  ),
                  batch.results.count == chunk.count else { continue }
            for (address, result) in zip(chunk, batch.results) {
                guard result.accepted, let canonicalAddress = result.canonicalAddress else {
                    continue
                }
                identities[address] = canonicalAddress
            }
        }
        return identities
    }

    @discardableResult
    func deleteBookmark(address: String) -> Bool {
        guard let url = URL(string: address), Self.isBrowserPageURL(url),
              let canonical = Self.canonicalAddress(url) else { return false }
        let succeeded = deleteBookmarkRows(matching: canonical)
        if succeeded {
            scheduleSyncAfterLocalChange()
        }
        return succeeded
    }

    /// Delete every row whose sync-canonical identity matches `canonical`.
    ///
    /// The shared storage layer deletes by `LOWER(address) = LOWER(?)`, which
    /// folds the path case as well; deleting `/Docs` would also delete `/docs`.
    /// Resolve the rows here and delete them by primary key so path-sensitive
    /// identity is preserved. Legacy casing duplicates may have different ids,
    /// so every matching row must be removed in one unstar.
    @discardableResult
    private func deleteBookmarkRows(matching canonical: String) -> Bool {
        guard let database else { return false }
        // Read the whole table, not the newest page: a duplicate outside the
        // UI's recency window would otherwise survive and re-star the page.
        let bookmarks = database.loadAllBookmarks()
        let identities = Self.canonicalAddresses(bookmarks.map { $0.address })
        let matches = bookmarks.filter { identities[$0.address] == canonical }
        guard !matches.isEmpty else { return false }
        var deletedAny = false
        for match in matches where database.deleteBookmark(id: match.id) {
            deletedAny = true
        }
        return deletedAny
    }

    /// Add or remove a bookmark by address. This is the only explicit path that
    /// deletes a bookmark; closing a tab must not call it.
    @discardableResult
    func setBookmark(title: String, address: String, favicon: String?, bookmarked: Bool) -> Bool {
        guard let url = URL(string: address), Self.isBrowserPageURL(url), let database,
              let normalizedAddress = Self.canonicalAddress(url) else {
            return false
        }
        let succeeded: Bool
        if bookmarked {
            let now = Int64(Date().timeIntervalSince1970)
            // Match against every row so a legacy bookmark older than the
            // newest page is reused instead of duplicated under a new id.
            let bookmarks = database.loadAllBookmarks()
            let identities = Self.canonicalAddresses(bookmarks.map { $0.address })
            var existing = bookmarks.first { identities[$0.address] == normalizedAddress }
            if existing == nil {
                // Unstarring keeps a sync tombstone. Reuse its stable identity
                // instead of creating a second row for the same canonical URL.
                let deleted = database.loadDeletedBookmarks()
                let deletedIdentities = Self.canonicalAddresses(deleted.map { $0.address })
                existing = deleted.first { deletedIdentities[$0.address] == normalizedAddress }
            }
            let item = AppleBrowserBookmarkItem(
                id: existing?.id ?? UUID().uuidString,
                title: normalizedTitle(title, url: url),
                // Reuse the stored address verbatim when a row already exists:
                // rewriting its address while retaining its id would collide
                // with the address-keyed upsert's primary key.
                address: existing?.address ?? normalizedAddress,
                createdAtUnixSeconds: existing?.createdAtUnixSeconds ?? now,
                updatedAtUnixSeconds: now,
                sortOrder: existing?.sortOrder ?? 0,
                favicon: favicon ?? existing?.favicon,
                ownerKind: "user",
                ownerId: existing?.ownerId ?? ""
            )
            succeeded = database.upsertBookmarkItem(item)
        } else {
            succeeded = deleteBookmarkRows(matching: normalizedAddress)
        }
        if succeeded {
            scheduleSyncAfterLocalChange()
        }
        return succeeded
    }

    @discardableResult
    func clearBookmarks() -> Bool {
        let succeeded = database?.clearBookmarks() == true
        if succeeded {
            scheduleSyncAfterLocalChange()
        }
        return succeeded
    }

    #if DEBUG
    /// Test seam: insert a bookmark verbatim so a test can reproduce a legacy
    /// store holding several differently-cased rows for one canonical URL.
    @discardableResult
    func upsertBookmarkRowForTesting(_ item: AppleBrowserBookmarkItem) -> Bool {
        database?.upsertBookmarkItem(item) ?? false
    }

    /// Test seam: read every live bookmark, bypassing the UI's recency cap, so a
    /// test can assert on rows outside the newest page.
    func loadAllBookmarksForTesting() -> [AppleBrowserBookmarkItem] {
        database?.loadAllBookmarks() ?? []
    }
    #endif

    /// One-time migration of legacy tab `isBookmarked` flags into the URL-keyed
    /// bookmark store. After this runs, bookmarks are written only through the
    /// explicit `setBookmark(...)` path, so an ordinary tab save can never
    /// re-insert a bookmark the user deleted or leak a stale star onto a new
    /// address. Guarded by a meta flag so it happens exactly once.
    func backfillBookmarksIfNeeded(_ tabs: [Tab]) {
        guard let database, !database.hasMetaFlag(iOSBookmarkBackfillKey) else { return }
        let now = Int64(Date().timeIntervalSince1970)
        // Legacy rows were keyed by the tab's UUID and stored their original
        // address. Reuse a sync-equivalent row's id and stored address so the
        // address-keyed upsert updates that row instead of colliding on its
        // primary key. Read the whole table so old rows are included.
        let existing = database.loadAllBookmarks()
        let items = bookmarkBackfillPlan(for: tabs, existing: existing, now: now)
        var succeeded = true
        for item in items {
            succeeded = database.upsertBookmarkItem(item) && succeeded
        }
        if succeeded {
            _ = database.setMetaFlag(iOSBookmarkBackfillKey)
            if !items.isEmpty {
                scheduleSyncAfterLocalChange()
            }
        }
    }

    /// Builds the rows the legacy migration will upsert. Split from the write
    /// so canonical collision avoidance is testable without a database. Reuse
    /// both the matching row's id and stored address; unmatched rows receive a
    /// fresh id so they cannot collide with a legacy row keyed by `tab.id`.
    func bookmarkBackfillPlan(
        for tabs: [Tab],
        existing: [AppleBrowserBookmarkItem],
        now: Int64
    ) -> [AppleBrowserBookmarkItem] {
        let addresses = existing.map { $0.address } + tabs.compactMap { $0.url?.absoluteString }
        let identities = Self.canonicalAddresses(addresses)
        return tabs.enumerated().compactMap { index, tab in
            guard tab.isBookmarked,
                  let url = tab.url,
                  Self.isBrowserPageURL(url),
                  let normalizedAddress = identities[url.absoluteString] else { return nil }
            let match = existing.first { identities[$0.address] == normalizedAddress }
            return AppleBrowserBookmarkItem(
                id: match?.id ?? UUID().uuidString,
                title: normalizedTitle(tab.title, url: url),
                address: match?.address ?? normalizedAddress,
                createdAtUnixSeconds: match?.createdAtUnixSeconds ?? now,
                updatedAtUnixSeconds: now,
                sortOrder: Int32(index),
                favicon: tab.icon ?? match?.favicon,
                ownerKind: match?.ownerKind ?? "tab",
                ownerId: match?.ownerId ?? tab.id.uuidString
            )
        }
    }

    func saveSession(tabs: [Tab], currentTabId: UUID?) {
        let now = Int64(Date().timeIntervalSince1970)
        let browserTabs = tabs.compactMap { tab -> (id: UUID, item: AppleBrowserSessionTab)? in
            guard let url = tab.url, Self.isBrowserPageURL(url) else { return nil }
            let item = AppleBrowserSessionTab(
                id: tab.id.uuidString,
                title: normalizedTitle(tab.title, url: url),
                address: url.absoluteString,
                createdAtUnixSeconds: now,
                updatedAtUnixSeconds: now
            )
            return (tab.id, item)
        }

        let activeTabIndex: Int32
        if let currentTabId,
           let index = browserTabs.firstIndex(where: { $0.id == currentTabId }) {
            activeTabIndex = Int32(index)
        } else {
            activeTabIndex = 0
        }

        let snapshot = AppleBrowserSessionSnapshot(
            activeTabIndex: activeTabIndex,
            tabs: browserTabs.map { $0.item },
            surfaceKind: "ios"
        )
        if database?.saveSession(snapshot: snapshot) == true {
            scheduleSyncAfterLocalChange()
        }
    }

    func loadSessionTabs() -> (tabs: [Tab], currentTabId: UUID?)? {
        guard let snapshot = database?.loadSession() else { return nil }
        let tabs = snapshot.tabs.compactMap { item -> Tab? in
            guard let url = URL(string: item.address), Self.isBrowserPageURL(url) else { return nil }
            return Tab(
                id: UUID(uuidString: item.id) ?? stableUUID(for: "session:\(item.id):\(item.address)"),
                title: normalizedTitle(item.title, url: url),
                url: url
            )
        }
        guard !tabs.isEmpty else { return nil }

        let activeIndex = Int(snapshot.activeTabIndex)
        let currentTabId = tabs.indices.contains(activeIndex) ? tabs[activeIndex].id : tabs.first?.id
        return (tabs, currentTabId)
    }

    private func recordVisit(title: String, url: URL, visitedAt: Date) {
        guard Self.isBrowserPageURL(url) else { return }
        let item = AppleBrowserHistoryItem(
            title: normalizedTitle(title, url: url),
            address: url.absoluteString,
            visitedAtUnixSeconds: Int64(visitedAt.timeIntervalSince1970),
            visitCount: 1
        )
        if database?.recordHistoryVisit(item) == true {
            scheduleSyncAfterLocalChange()
        }
    }

    private func scheduleSyncAfterLocalChange() {
        guard let syncScheduler else { return }
        Task {
            await syncScheduler.scheduleAfterLocalChange()
        }
    }

    private static func databasePath() -> String {
        let fileManager = FileManager.default
        let appSupport = fileManager.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
        let appFolder = appSupport.appendingPathComponent("Actrium", isDirectory: true)
        if !fileManager.fileExists(atPath: appFolder.path) {
            try? fileManager.createDirectory(at: appFolder, withIntermediateDirectories: true)
        }
        return AppleBrowserStorageDatabase.databasePath(in: appFolder)
    }

    static func isBrowserPageURL(_ url: URL) -> Bool {
        let scheme = url.scheme?.lowercased()
        return scheme == "http" || scheme == "https"
    }

    private func historyItem(from item: AppleBrowserHistoryItem) -> HistoryItem? {
        guard let url = URL(string: item.address), Self.isBrowserPageURL(url) else { return nil }
        return HistoryItem(
            id: stableUUID(for: "history:\(item.address)"),
            title: normalizedTitle(item.title, url: url),
            appURL: url,
            visitTime: Date(timeIntervalSince1970: TimeInterval(item.visitedAtUnixSeconds))
        )
    }

    private func browserHistoryItem(from item: HistoryItem) -> AppleBrowserHistoryItem? {
        guard let url = item.appURL, Self.isBrowserPageURL(url) else { return nil }
        return AppleBrowserHistoryItem(
            title: normalizedTitle(item.title, url: url),
            address: url.absoluteString,
            visitedAtUnixSeconds: Int64(item.visitTime.timeIntervalSince1970),
            visitCount: 1
        )
    }

    private func normalizedTitle(_ title: String, url: URL) -> String {
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            return trimmed
        }
        if let host = url.host, !host.isEmpty {
            return host
        }
        return url.absoluteString
    }

    private func stableUUID(for value: String) -> UUID {
        let bytes = stableIdentifierBytes(for: value)
        return UUID(uuid: (
            bytes[0], bytes[1], bytes[2], bytes[3],
            bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11],
            bytes[12], bytes[13], bytes[14], bytes[15]
        ))
    }

    private func stableIdentifierBytes(for value: String) -> [UInt8] {
        let first = fnv1a64(value.utf8)
        let second = fnv1a64(("actrium:" + value).utf8)
        var bytes = [UInt8](repeating: 0, count: 16)
        for index in 0..<8 {
            bytes[index] = UInt8((first >> UInt64((7 - index) * 8)) & 0xff)
            bytes[index + 8] = UInt8((second >> UInt64((7 - index) * 8)) & 0xff)
        }
        bytes[6] = (bytes[6] & 0x0f) | 0x50
        bytes[8] = (bytes[8] & 0x3f) | 0x80
        return bytes
    }

    private func fnv1a64<T: Sequence>(_ bytes: T) -> UInt64 where T.Element == UInt8 {
        var hash: UInt64 = 0xcbf29ce484222325
        for byte in bytes {
            hash ^= UInt64(byte)
            hash = hash &* 0x100000001b3
        }
        return hash
    }
}
