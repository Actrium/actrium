import SwiftUI
import ActriumCore

// MARK: - Favicon cache (phone twin of the macOS FaviconCache)

/// In-memory favicon cache that fetches `/favicon.ico` from the page's origin.
/// Mirrors the macOS implementation: origin-keyed, ephemeral session without
/// cookies, and a hard size cap.
final class PhoneFaviconCache: @unchecked Sendable {
    static let shared = PhoneFaviconCache()
    private static let maximumFaviconBytes = 1_048_576

    private var cache: [String: UIImage] = [:]
    private let lock = NSLock()
    private let session: URLSession

    private init() {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpCookieStorage = nil
        configuration.httpShouldSetCookies = false
        session = URLSession(configuration: configuration)
    }

    private static func originKey(for pageURL: URL) -> String? {
        guard let scheme = pageURL.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              let host = pageURL.host?.lowercased(), !host.isEmpty else { return nil }
        return "\(scheme)://\(host)\(pageURL.port.map { ":\($0)" } ?? "")"
    }

    func cached(for pageURL: URL) -> UIImage? {
        guard let key = Self.originKey(for: pageURL) else { return nil }
        lock.lock()
        defer { lock.unlock() }
        return cache[key]
    }

    func image(for pageURL: URL) async -> UIImage? {
        if let cached = cached(for: pageURL) { return cached }
        guard let key = Self.originKey(for: pageURL),
              var components = URLComponents(url: pageURL, resolvingAgainstBaseURL: false) else {
            return nil
        }
        components.user = nil
        components.password = nil
        components.path = "/favicon.ico"
        components.query = nil
        components.fragment = nil
        guard let url = components.url else { return nil }
        var request = URLRequest(url: url)
        request.timeoutInterval = 12
        do {
            let (bytes, response) = try await session.bytes(for: request)
            guard (response as? HTTPURLResponse).map({ (200..<300).contains($0.statusCode) }) ?? false,
                  response.expectedContentLength <= Self.maximumFaviconBytes else { return nil }
            var data = Data()
            data.reserveCapacity(min(max(Int(response.expectedContentLength), 0), Self.maximumFaviconBytes))
            for try await byte in bytes {
                guard data.count < Self.maximumFaviconBytes else { return nil }
                data.append(byte)
            }
            guard let image = UIImage(data: data) else { return nil }
            lock.lock()
            cache[key] = image
            lock.unlock()
            return image
        } catch {
            return nil
        }
    }
}

// MARK: - Phone start page

extension Tab {
    /// The blank shell tab a phone "new tab" creates: it carries the welcome
    /// placeholder HTML and carries no address, app or system page yet.
    var isPhoneStartPage: Bool {
        url == nil && appId == nil && systemTabType == nil && htmlContent != nil
    }
}

/// The phone adaptation of the macOS start page: a Favorites / History
/// section switcher on top and a four-column grid of tiles, each tile showing
/// the site's own icon (first-letter fallback) above the site name.
struct PhoneStartPageView: View {
    let bookmarks: [AppleBrowserBookmarkItem]
    let historyItems: [HistoryItem]
    let onOpen: (URL) -> Void

    private enum Section: String, CaseIterable {
        case favorites = "Favorites"
        case history = "History"
    }

    @State private var section: Section = .favorites

    private let columns = [
        GridItem(.flexible(), spacing: 12),
        GridItem(.flexible(), spacing: 12),
        GridItem(.flexible(), spacing: 12),
        GridItem(.flexible(), spacing: 12),
    ]

    var body: some View {
        VStack(spacing: 16) {
            sectionSwitcher
            if bookmarks.isEmpty && historyItems.isEmpty {
                // Both sections empty (fresh install): mirror the macOS start
                // page's StartPageEmptyState instead of an empty grid.
                PhoneStartPageEmptyState()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVGrid(columns: columns, alignment: .leading, spacing: 18) {
                        switch section {
                        case .favorites:
                            ForEach(bookmarks.prefix(24), id: \.id) { bookmark in
                                PhoneStartPageTile(
                                    pageURL: URL(string: bookmark.address),
                                    name: bookmark.title,
                                    fallbackColors: Self.tintColors(for: bookmark.title)
                                ) { url in
                                    onOpen(url)
                                }
                            }
                        case .history:
                            ForEach(historyItems.prefix(24)) { item in
                                PhoneStartPageTile(
                                    pageURL: item.appURL,
                                    name: Self.hostName(of: item.appURL) ?? item.title,
                                    fallbackColors: Self.tintColors(for: item.title)
                                ) { url in
                                    onOpen(url)
                                }
                            }
                        }
                    }
                    .padding(.horizontal, 16)
                    .padding(.bottom, 24)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(ActriumTheme.workspaceBackground)
    }

    // MARK: Section switcher

    /// Transparent segment style shared with the phone tab switcher: a
    /// faint primary-tinted track, selected pill on the active-tab plate.
    private var sectionSwitcher: some View {
        HStack(spacing: 4) {
            ForEach(Section.allCases, id: \.self) { candidate in
                let isSelected = candidate == section
                Button {
                    withAnimation(.easeInOut(duration: 0.15)) {
                        section = candidate
                    }
                } label: {
                    Text(candidate.rawValue)
                        .font(.system(size: 13, weight: isSelected ? .semibold : .regular))
                        .foregroundStyle(isSelected ? ActriumTheme.label : ActriumTheme.secondaryLabel)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 7)
                        .background {
                            if isSelected {
                                Capsule()
                                    .fill(ActriumTheme.activeTabPlate)
                            }
                        }
                }
                .buttonStyle(.plain)
            }
        }
        .padding(4)
        .background(
            Capsule().fill(Color.primary.opacity(0.06))
        )
        .padding(.horizontal, 16)
        .padding(.top, 12)
    }

    // MARK: Tile fallback styling

    /// Deterministic tint pair for the first-letter fallback, so a site keeps
    /// one colour across appearances of the grid.
    private static func tintColors(for name: String) -> (background: Color, text: Color) {
        var hash: UInt64 = 5381
        for scalar in name.unicodeScalars { hash = (hash << 5) &+ hash &+ UInt64(scalar.value) }
        let hue = Double(hash % 360) / 360
        let background = Color(hue: hue, saturation: 0.35, brightness: 0.9)
        return (background, .primary)
    }

    private static func hostName(of url: URL?) -> String? {
        guard let host = url?.host, !host.isEmpty else { return nil }
        // Strip the www. prefix like the macOS grid's extractDomain so both
        // shells label the same site identically (www.example.com ->
        // example.com).
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }
}

// MARK: - Empty state

/// The phone twin of the macOS StartPageEmptyState: shown when favorites and
/// recent history are both empty, e.g. on a fresh install.
private struct PhoneStartPageEmptyState: View {
    var body: some View {
        VStack(spacing: 16) {
            Text("🌐")
                .font(.system(size: 64))
                .opacity(0.3)

            Text("Enter a URL to get started")
                .font(.system(size: 16))
                .foregroundColor(ActriumTheme.secondaryLabel)

            Text("Your favorites and recent history will appear here")
                .font(.system(size: 13))
                .foregroundColor(ActriumTheme.secondaryLabel.opacity(0.75))
                .multilineTextAlignment(.center)
        }
    }
}

// MARK: - Tile

/// One grid cell: a rounded plate holding the site's own icon (or the first
/// letter of the site name), with the site name beneath.
private struct PhoneStartPageTile: View {
    let pageURL: URL?
    let name: String
    let fallbackColors: (background: Color, text: Color)
    let onOpen: (URL) -> Void

    @State private var icon: UIImage?

    private let plateSide: CGFloat = 60
    private let plateRadius: CGFloat = 14

    /// The icon is the tile's subject, inset on the plate rather than filling
    /// it: an upscaled favicon edge to edge blurs, and the tint has to stay
    /// visible behind the letter fallback. Matches the macOS start page tile.
    private var iconSide: CGFloat { (plateSide * 0.62).rounded() }

    var body: some View {
        VStack(spacing: 6) {
            ZStack {
                RoundedRectangle(cornerRadius: plateRadius)
                    .fill(fallbackColors.background)

                if let icon {
                    Image(uiImage: icon)
                        .resizable()
                        .interpolation(.high)
                        .aspectRatio(contentMode: .fit)
                        .frame(width: iconSide, height: iconSide)
                } else {
                    Text(String(name.prefix(1)).uppercased())
                        .font(.system(size: 22, weight: .medium))
                        .foregroundStyle(fallbackColors.text)
                }
            }
            .frame(width: plateSide, height: plateSide)
            .clipShape(RoundedRectangle(cornerRadius: plateRadius))

            Text(name)
                .font(.system(size: 11))
                .foregroundStyle(ActriumTheme.label)
                .lineLimit(1)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity)
        }
        .contentShape(Rectangle())
        .onTapGesture {
            if let pageURL { onOpen(pageURL) }
        }
        .task(id: pageURL?.host) {
            guard let pageURL else {
                icon = nil
                return
            }
            icon = await PhoneFaviconCache.shared.image(for: pageURL)
        }
    }
}
