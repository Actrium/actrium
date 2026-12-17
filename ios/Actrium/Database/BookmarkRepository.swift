import Foundation
import ActriumCore

/// Repository for the app-local bookmark table (native SQLite3).
///
/// Used for targets the shared browser-storage bookmark store rejects, in
/// particular Realm addresses (`actr://…`). Mirrors the macOS
/// `BookmarkRepository`.
final class BookmarkRepository {
    private let db = DatabaseManager.shared
    private let tagRepo = TagRepository()
    private let sql = coreBookmarkRepositorySql()

    // MARK: - CRUD Operations

    /// Add a new bookmark (skips if the URL is nil or already bookmarked).
    func add(_ bookmark: Bookmark) {
        guard let url = bookmark.appURL else { return }
        if isBookmarked(appURL: url) { return }

        db.execute(
            sql.insertBookmark,
            coreParams: coreBookmarkInsertParams(bookmark: coreBookmarkInfo(from: bookmark))
        )
        tagRepo.setTagsForBookmark(
            bookmarkId: bookmark.id, tagIds: bookmark.tags.map(\.id)
        )
    }

    /// Delete a bookmark by id.
    func delete(id: UUID) {
        db.execute(sql.deleteById, params: [id.uuidString])
        // Note: bookmark_tags entries are deleted via CASCADE
    }

    /// Every local bookmark, newest first.
    func getAll() -> [Bookmark] {
        let rows = db.query(sql.selectAll)
        return rows.map { row in
            let bookmarkId = UUID(uuidString: row["id"] as? String ?? "") ?? UUID()
            let tags = tagRepo.getTagsForBookmark(bookmarkId: bookmarkId)
            return mapRowToBookmark(row, tags: tags)
        }
    }

    /// Check if an app URL is bookmarked.
    func isBookmarked(appURL: URL) -> Bool {
        let count = db.queryScalar(
            sql.countByAppUrl,
            params: [appURL.absoluteString]
        ) as? Int64 ?? 0
        return count > 0
    }

    /// Get the bookmark stored for an app URL.
    func getBookmark(for appURL: URL) -> Bookmark? {
        let rows = db.query(sql.selectByAppUrl, params: [appURL.absoluteString])
        guard let row = rows.first else { return nil }
        let bookmarkId = UUID(uuidString: row["id"] as? String ?? "") ?? UUID()
        let tags = tagRepo.getTagsForBookmark(bookmarkId: bookmarkId)
        return mapRowToBookmark(row, tags: tags)
    }

    // MARK: - Helpers

    private func coreBookmarkInfo(from bookmark: Bookmark) -> CoreBookmarkInfo {
        CoreBookmarkInfo(
            id: bookmark.id.uuidString,
            title: bookmark.title,
            appUrl: bookmark.appURL?.absoluteString,
            appId: bookmark.appId,
            createdAtSeconds: Int64(bookmark.createdAt.timeIntervalSince1970),
            lastUsedAtSeconds: bookmark.lastUsedAt.map { Int64($0.timeIntervalSince1970) },
            publisher: bookmark.publisher,
            notes: bookmark.notes,
            favicon: bookmark.favicon
        )
    }

    private func mapRowToBookmark(_ row: [String: Any], tags: [Tag]) -> Bookmark {
        let bookmark = coreBookmarkFromRow(row: CoreBookmarkRowInfo(
            id: row["id"] as? String ?? "",
            title: row["title"] as? String ?? "",
            appUrl: row["app_url"] as? String,
            appId: row["app_id"] as? String,
            createdAtSeconds: row["created_at"] as? Int64 ?? 0,
            lastUsedAtSeconds: row["last_used_at"] as? Int64,
            publisher: row["publisher"] as? String,
            notes: row["notes"] as? String,
            favicon: row["favicon"] as? String
        ))

        return Bookmark(
            id: UUID(uuidString: bookmark.id) ?? UUID(),
            title: bookmark.title,
            appURL: bookmark.appUrl.flatMap { URL(string: $0) },
            appId: bookmark.appId,
            createdAt: Date(timeIntervalSince1970: TimeInterval(bookmark.createdAtSeconds)),
            lastUsedAt: bookmark.lastUsedAtSeconds.map {
                Date(timeIntervalSince1970: TimeInterval($0))
            },
            publisher: bookmark.publisher,
            notes: bookmark.notes,
            favicon: bookmark.favicon,
            tags: tags
        )
    }
}
