import SwiftUI

/// Native SwiftUI StartPage - Safari-style start page with favorites and history
/// Replaces the React Native StartPage for instant startup without XPC overhead
struct StartPageView: View {
    let bookmarks: [Bookmark]
    let recentHistory: [HistoryItem]
    let containerSize: CGSize
    let isCompactMode: Bool
    var tabGroups: [TabGroup] = []
    let onNavigate: (URL) -> Void
    var onOpenInNewTab: ((URL) -> Void)? = nil
    var onOpenInNewWindow: ((URL) -> Void)? = nil
    var onOpenInNewTabGroup: ((URL) -> Void)? = nil
    var onOpenInTabGroup: ((URL, UUID) -> Void)? = nil
    var onDeleteFavorite: ((Bookmark) -> Void)? = nil
    var onDeleteHistory: ((HistoryItem) -> Void)? = nil

    var body: some View {
        // 🔑 Only use isCompactMode flag, not containerSize
        // Native views are rendered inside TabPanel and scaled by actrium transform,
        // so containerSize is cardSize (small), but actual display size is viewportSize (large)
        if isCompactMode {
            CompactStartPageView(bookmarkCount: bookmarks.count)
        } else {
            FullStartPageView(
                bookmarks: bookmarks,
                recentHistory: recentHistory,
                tabGroups: tabGroups,
                onNavigate: onNavigate,
                onOpenInNewTab: onOpenInNewTab,
                onOpenInNewWindow: onOpenInNewWindow,
                onOpenInNewTabGroup: onOpenInNewTabGroup,
                onOpenInTabGroup: onOpenInTabGroup,
                onDeleteFavorite: onDeleteFavorite,
                onDeleteHistory: onDeleteHistory
            )
        }
    }
}

// MARK: - Compact View

/// Compact view shown in Overview mode or small containers
private struct CompactStartPageView: View {
    let bookmarkCount: Int
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        ZStack {
            StartPageColors.background(for: colorScheme)

            VStack(spacing: 8) {
                Text("🏠")
                    .font(.system(size: 48))

                Text("Start Page")
                    .font(.system(size: 16, weight: .medium))
                    .foregroundStyle(StartPageColors.sectionTitle)

                if bookmarkCount > 0 {
                    Text("\(bookmarkCount) favorites")
                        .font(.system(size: 12))
                        .foregroundStyle(StartPageColors.historyTitle)
                }
            }
        }
    }
}

// MARK: - Full View

/// Full start page view with Favorites and History grids
private struct FullStartPageView: View {
    let bookmarks: [Bookmark]
    let recentHistory: [HistoryItem]
    let tabGroups: [TabGroup]
    let onNavigate: (URL) -> Void
    let onOpenInNewTab: ((URL) -> Void)?
    let onOpenInNewWindow: ((URL) -> Void)?
    let onOpenInNewTabGroup: ((URL) -> Void)?
    let onOpenInTabGroup: ((URL, UUID) -> Void)?
    let onDeleteFavorite: ((Bookmark) -> Void)?
    let onDeleteHistory: ((HistoryItem) -> Void)?
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        ZStack(alignment: .topLeading) {
            StartPageColors.background(for: colorScheme)

            ScrollView {
                VStack(alignment: .leading, spacing: 32) {
                    // Favorites Section
                    if !bookmarks.isEmpty {
                        VStack(alignment: .leading, spacing: 16) {
                            StartPageSectionHeader(title: "Favorites")
                            FavoritesGrid(
                                bookmarks: bookmarks,
                                tabGroups: tabGroups,
                                onSelect: { bookmark in
                                    if let url = bookmark.appURL {
                                        onNavigate(url)
                                    }
                                },
                                onOpenInNewTab: onOpenInNewTab,
                                onOpenInNewWindow: onOpenInNewWindow,
                                onOpenInNewTabGroup: onOpenInNewTabGroup,
                                onOpenInTabGroup: onOpenInTabGroup,
                                onDelete: onDeleteFavorite
                            )
                        }
                    }

                    // Recently Visited Section
                    if !recentHistory.isEmpty {
                        VStack(alignment: .leading, spacing: 16) {
                            StartPageSectionHeader(title: "Recently Visited")
                            HistoryGrid(
                                items: recentHistory,
                                tabGroups: tabGroups,
                                onSelect: { item in
                                    if let url = item.appURL {
                                        onNavigate(url)
                                    }
                                },
                                onOpenInNewTab: onOpenInNewTab,
                                onOpenInNewWindow: onOpenInNewWindow,
                                onOpenInNewTabGroup: onOpenInNewTabGroup,
                                onOpenInTabGroup: onOpenInTabGroup,
                                onDelete: onDeleteHistory
                            )
                        }
                    }

                    // Empty State
                    if bookmarks.isEmpty && recentHistory.isEmpty {
                        StartPageEmptyState()
                            .frame(maxWidth: .infinity)
                    }
                }
                // Sections stay leading-aligned as one column, but the
                // column itself is capped and centered so a wide window does
                // not push the whole Start Page against the left edge.
                .frame(maxWidth: 900, alignment: .leading)
                .padding(40)
                .frame(maxWidth: .infinity, alignment: .center)
            }
        }
    }
}

// MARK: - Preview

#if DEBUG
struct StartPageView_Previews: PreviewProvider {
    static var previews: some View {
        // Full view with content
        StartPageView(
            bookmarks: [
                Bookmark(title: "GitHub", appURL: URL(string: "https://github.com")),
                Bookmark(title: "Apple", appURL: URL(string: "https://apple.com")),
            ],
            recentHistory: [
                HistoryItem(title: "Google", appURL: URL(string: "https://google.com")),
            ],
            containerSize: CGSize(width: 800, height: 600),
            isCompactMode: false,
            onNavigate: { _ in }
        )
        .frame(width: 800, height: 600)
        .previewDisplayName("Full View")

        // Compact view
        StartPageView(
            bookmarks: [
                Bookmark(title: "GitHub", appURL: URL(string: "https://github.com")),
            ],
            recentHistory: [],
            containerSize: CGSize(width: 200, height: 150),
            isCompactMode: true,
            onNavigate: { _ in }
        )
        .frame(width: 200, height: 150)
        .previewDisplayName("Compact View")

        // Empty state
        StartPageView(
            bookmarks: [],
            recentHistory: [],
            containerSize: CGSize(width: 800, height: 600),
            isCompactMode: false,
            onNavigate: { _ in }
        )
        .frame(width: 800, height: 600)
        .previewDisplayName("Empty State")
    }
}
#endif
