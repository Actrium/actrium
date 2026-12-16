import SwiftUI
import AppKit

// MARK: - Favorites Grid

/// Grid of favorite bookmarks, matching RN StartPage layout
struct FavoritesGrid: View {
    let bookmarks: [Bookmark]
    let tabGroups: [TabGroup]
    let onSelect: (Bookmark) -> Void
    let onOpenInNewTab: ((URL) -> Void)?
    let onOpenInNewWindow: ((URL) -> Void)?
    let onOpenInNewTabGroup: ((URL) -> Void)?
    let onOpenInTabGroup: ((URL, UUID) -> Void)?
    let onDelete: ((Bookmark) -> Void)?

    // Layout constants matching RN implementation
    private let iconSize: CGFloat = 64
    private let itemWidth: CGFloat = 80
    private let spacing: CGFloat = 20

    var body: some View {
        LazyVGrid(
            columns: [GridItem(.adaptive(minimum: itemWidth), spacing: spacing)],
            alignment: .leading,
            spacing: spacing
        ) {
            ForEach(bookmarks.prefix(16)) { bookmark in
                FavoriteItem(bookmark: bookmark)
                    .onTapGesture {
                        onSelect(bookmark)
                    }
                    .startPageItemContextMenu(
                        url: bookmark.appURL,
                        tabGroups: tabGroups,
                        onOpenInNewTab: onOpenInNewTab,
                        onOpenInNewWindow: onOpenInNewWindow,
                        onOpenInNewTabGroup: onOpenInNewTabGroup,
                        onOpenInTabGroup: onOpenInTabGroup,
                        onDelete: { onDelete?(bookmark) }
                    )
            }
        }
    }
}

// MARK: - Site Icon

/// Rounded tile holding a site's own icon, falling back to the first letter of
/// the site name on the section's tint when the site publishes no icon.
private struct StartPageSiteIcon: View {
    let url: URL?
    let fallbackText: String
    let size: CGFloat
    let cornerRadius: CGFloat

    @State private var icon: NSImage?
    /// Whether the fetched icon carries its own background. A transparent
    /// icon gets a light plate behind it; one with a background keeps it.
    @State private var iconIsTransparent = true

    /// The icon reads as the tile's subject, so it sits inset on the plate
    /// rather than filling it: an upscaled favicon edge to edge blurs, and the
    /// tint has to stay visible behind the letter fallback.
    private var iconSide: CGFloat { (size * 0.62).rounded() }

    var body: some View {
        ZStack {
            // Only transparent artwork needs a plate: a light grey field keeps
            // it readable. An icon that brings its own background keeps it.
            if icon == nil || iconIsTransparent {
                RoundedRectangle(cornerRadius: cornerRadius)
                    .fill(lightPlate)
            }

            if let icon {
                Image(nsImage: icon)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: .fit)
                    .frame(width: iconSide, height: iconSide)
            } else {
                Text(fallbackText)
                    .font(.system(size: size * 0.42, weight: .medium))
                    .foregroundColor(.primary)
            }
        }
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: cornerRadius))
        .task(id: url?.host) {
            guard let url else {
                icon = nil
                iconIsTransparent = true
                return
            }
            icon = await FaviconCache.shared.image(for: url)
            if let icon {
                iconIsTransparent = Self.hasTransparentBackground(icon)
            }
        }
    }

    /// The light grey field behind transparent artwork, per appearance.
    private var lightPlate: Color {
        AppColors.usesDarkAppearance
            ? Color(nsColor: NSColor(calibratedWhite: 0.20, alpha: 1))
            : Color(nsColor: NSColor(calibratedWhite: 0.95, alpha: 1))
    }

    /// Samples the icon and reports whether a meaningful share of it is
    /// see-through. A logo on a transparent canvas leaves its corners empty;
    /// an icon that ships a background covers the whole square.
    private static func hasTransparentBackground(_ image: NSImage) -> Bool {
        guard let cgImage = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
            return true
        }
        let side = 16
        var pixels = [UInt8](repeating: 0, count: side * side * 4)
        guard let context = CGContext(
            data: &pixels,
            width: side,
            height: side,
            bitsPerComponent: 8,
            bytesPerRow: side * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else { return true }
        context.draw(cgImage, in: CGRect(x: 0, y: 0, width: side, height: side))

        var transparentSamples = 0
        for index in stride(from: 3, to: pixels.count, by: 4) where pixels[index] < 250 {
            transparentSamples += 1
        }
        return transparentSamples > (side * side) / 20
    }
}

/// Single favorite item
private struct FavoriteItem: View {
    let bookmark: Bookmark

    private let iconSize: CGFloat = 64
    private let titleHeight: CGFloat = 30
    private let itemWidth: CGFloat = 80

    var body: some View {
        let trimmedTitle = bookmark.title.trimmingCharacters(in: .whitespacesAndNewlines)
        let displayLabel = trimmedTitle.isEmpty ? (bookmark.appURL?.absoluteString ?? "") : trimmedTitle
        let firstChar = String(displayLabel.prefix(1)).uppercased()

        VStack(spacing: 8) {
            StartPageSiteIcon(
                url: bookmark.appURL,
                fallbackText: firstChar,
                size: iconSize,
                cornerRadius: 16
            )

            Text(displayLabel)
                .font(.system(size: 11))
                .foregroundColor(StartPageColors.favoriteTitle)
                .lineLimit(2)
                .truncationMode(.tail)
                .multilineTextAlignment(.center)
                .frame(width: itemWidth, height: titleHeight, alignment: .top)
        }
        .frame(width: itemWidth, height: iconSize + 8 + titleHeight, alignment: .top)
        .contentShape(Rectangle())
    }
}

// MARK: - History Grid

/// Grid of recent history items, matching RN StartPage layout
struct HistoryGrid: View {
    let items: [HistoryItem]
    let tabGroups: [TabGroup]
    let onSelect: (HistoryItem) -> Void
    let onOpenInNewTab: ((URL) -> Void)?
    let onOpenInNewWindow: ((URL) -> Void)?
    let onOpenInNewTabGroup: ((URL) -> Void)?
    let onOpenInTabGroup: ((URL, UUID) -> Void)?
    let onDelete: ((HistoryItem) -> Void)?

    // Layout constants matching RN implementation
    private let iconSize: CGFloat = 56
    private let itemWidth: CGFloat = 70
    private let spacing: CGFloat = 16

    var body: some View {
        LazyVGrid(
            columns: [GridItem(.adaptive(minimum: itemWidth), spacing: spacing)],
            alignment: .leading,
            spacing: spacing
        ) {
            ForEach(items.prefix(16)) { item in
                HistoryGridItem(item: item)
                    .onTapGesture {
                        onSelect(item)
                    }
                    .startPageItemContextMenu(
                        url: item.appURL,
                        tabGroups: tabGroups,
                        onOpenInNewTab: onOpenInNewTab,
                        onOpenInNewWindow: onOpenInNewWindow,
                        onOpenInNewTabGroup: onOpenInNewTabGroup,
                        onOpenInTabGroup: onOpenInTabGroup,
                        onDelete: { onDelete?(item) }
                    )
            }
        }
    }
}

/// Single history item
private struct HistoryGridItem: View {
    let item: HistoryItem

    private let iconSize: CGFloat = 56
    private let titleHeight: CGFloat = 30
    private let itemWidth: CGFloat = 70

    var body: some View {
        let trimmedTitle = item.title.trimmingCharacters(in: .whitespacesAndNewlines)
        let displayLabel = trimmedTitle.isEmpty ? (item.appURL?.absoluteString ?? "") : trimmedTitle
        let firstChar = String(displayLabel.prefix(1)).uppercased()

        VStack(spacing: 6) {
            StartPageSiteIcon(
                url: item.appURL,
                fallbackText: firstChar,
                size: iconSize,
                cornerRadius: 14
            )

            Text(displayLabel)
                .font(.system(size: 11))
                .foregroundColor(StartPageColors.favoriteTitle)
                .lineLimit(2)
                .truncationMode(.tail)
                .multilineTextAlignment(.center)
                .frame(width: itemWidth, height: titleHeight, alignment: .top)
        }
        .frame(width: itemWidth, height: iconSize + 6 + titleHeight, alignment: .top)
        .contentShape(Rectangle())
    }

    /// Extract domain from URL, removing www. prefix
    private func extractDomain(from url: URL?) -> String {
        guard let url = url, let host = url.host else {
            return url?.absoluteString ?? ""
        }
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }
}

// MARK: - Empty State

/// Empty state view when no bookmarks or history
struct StartPageEmptyState: View {
    var body: some View {
        VStack(spacing: 16) {
            Text("🌐")
                .font(.system(size: 64))
                .opacity(0.3)

            Text("Enter a URL or drop an app")
                .font(.system(size: 16))
                .foregroundColor(StartPageColors.emptyTitle)

            Text("Your favorites and recent history will appear here")
                .font(.system(size: 13))
                .foregroundColor(StartPageColors.emptySubtitle)
                .multilineTextAlignment(.center)
        }
        .padding(.vertical, 120)
    }
}

// MARK: - Section Header

/// Section header with title
struct StartPageSectionHeader: View {
    let title: String

    var body: some View {
        Text(title)
            .font(.system(size: 20, weight: .semibold))
            .foregroundColor(StartPageColors.sectionTitle)
    }
}

// MARK: - Item Context Menu

private extension View {
    func startPageItemContextMenu(
        url: URL?,
        tabGroups: [TabGroup],
        onOpenInNewTab: ((URL) -> Void)?,
        onOpenInNewWindow: ((URL) -> Void)?,
        onOpenInNewTabGroup: ((URL) -> Void)?,
        onOpenInTabGroup: ((URL, UUID) -> Void)?,
        onDelete: @escaping () -> Void
    ) -> some View {
        self.contextMenu {
            if let url {
                Button("Open in New Tab") {
                    onOpenInNewTab?(url)
                }
                Button("Open in New Window") {
                    onOpenInNewWindow?(url)
                }
                Menu("Open in Tab Group") {
                    Button("New Tab Group") {
                        onOpenInNewTabGroup?(url)
                    }
                    Divider()
                    Button("All Tab Groups") {}
                        .disabled(true)
                    Divider()
                    if tabGroups.isEmpty {
                        Button("No Tab Groups") {}
                            .disabled(true)
                    } else {
                        ForEach(tabGroups) { group in
                            Button(group.name.isEmpty ? group.color.displayName : group.name) {
                                onOpenInTabGroup?(url, group.id)
                            }
                        }
                    }
                }
                Divider()
                Button("Copy Address") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(url.absoluteString, forType: .string)
                }
            }
            Button("Delete", role: .destructive) {
                onDelete()
            }
        }
    }
}
