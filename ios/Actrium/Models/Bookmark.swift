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

    /// Addresses Favorites, the tab-switcher search and the RN Library page
    /// can route back to content. Shared by the add-bookmark sheet, the tab
    /// actions and "Add All Tabs to Favorites" so every entry point accepts exactly
    /// the same schemes; an unsupported scheme would save a row that silently
    /// does nothing when tapped.
    static func canBookmark(_ url: URL?) -> Bool {
        guard let url else { return false }
        if BrowserDataRepository.isBrowserPageURL(url) {
            return url.host?.isEmpty == false
        }
        if RealmLinkRouter.route(url.absoluteString) != nil {
            return url.host?.isEmpty == false
        }
        // `historyEntryRoute` only reopens a local file while it exists.
        return url.isFileURL
            && FileManager.default.fileExists(atPath: url.standardizedFileURL.path)
    }
}
