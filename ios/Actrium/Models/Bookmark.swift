import Foundation

/// A bookmark kept in the app-local bookmark table.
///
/// The shared browser-storage bookmark store only accepts `http`/`https` (and
/// the `about:` session pages), so Realm addresses (`actr://…`) and other
/// non-browser targets live here instead. Mirrors the macOS `Bookmark` model.
struct Bookmark: Identifiable, Codable, Equatable, Hashable {
    let id: UUID
    var title: String
    var appURL: URL?
    var appId: String?
    var createdAt: Date
    var lastUsedAt: Date?
    var publisher: String?
    var notes: String?
    var favicon: String?
    var tags: [Tag]

    init(
        id: UUID = UUID(),
        title: String,
        appURL: URL? = nil,
        appId: String? = nil,
        createdAt: Date = Date(),
        lastUsedAt: Date? = nil,
        publisher: String? = nil,
        notes: String? = nil,
        favicon: String? = nil,
        tags: [Tag] = []
    ) {
        self.id = id
        self.title = title
        self.appURL = appURL
        self.appId = appId
        self.createdAt = createdAt
        self.lastUsedAt = lastUsedAt
        self.publisher = publisher
        self.notes = notes
        self.favicon = favicon
        self.tags = tags
    }

    static func == (lhs: Bookmark, rhs: Bookmark) -> Bool {
        lhs.id == rhs.id
    }

    func hash(into hasher: inout Hasher) {
        hasher.combine(id)
    }
}

// MARK: - Factory Methods

extension Bookmark {
    /// Create a bookmark from a Tab.
    static func from(tab: Tab, publisher: String? = nil) -> Bookmark {
        Bookmark(
            title: tab.title.isEmpty ? "Untitled" : tab.title,
            appURL: tab.url,
            appId: tab.appId,
            publisher: publisher,
            favicon: tab.icon ?? "star.fill"
        )
    }
}
