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

/// The phone adaptation of the macOS start page: a four-column grid of tiles,
/// each showing the site's own icon (first-letter fallback) above the site
/// name. The Favorites / History switcher above it is `PhoneLibrarySwitcher`,
/// rendered by the host so it also spans the tab-backed Library pages.
struct PhoneStartPageView: View {
    let bookmarks: [AppleBrowserBookmarkItem]
    let onOpen: (URL) -> Void
    /// Optional page actions the host wires to its own navigation and storage.
    var onOpenInNewTab: ((URL) -> Void)? = nil
    var onDeleteBookmark: ((String) -> Void)? = nil

    private let columns = [
        GridItem(.flexible(), spacing: 12),
        GridItem(.flexible(), spacing: 12),
        GridItem(.flexible(), spacing: 12),
        GridItem(.flexible(), spacing: 12),
    ]

    var body: some View {
        Group {
            if bookmarks.isEmpty {
                // No favorites yet (fresh install): mirror the macOS start
                // page's StartPageEmptyState instead of an empty grid.
                PhoneStartPageEmptyState()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVGrid(columns: columns, alignment: .leading, spacing: 18) {
                        ForEach(bookmarks.prefix(24), id: \.id) { bookmark in
                            PhoneStartPageTile(
                                pageURL: URL(string: bookmark.address),
                                name: bookmark.title
                            ) { url in
                                onOpen(url)
                            }
                            .contextMenu {
                                pageMenu(
                                    address: bookmark.address,
                                    openInNewTab: onOpenInNewTab == nil ? nil : {
                                        if let url = URL(string: bookmark.address) {
                                            onOpenInNewTab?(url)
                                        }
                                    },
                                    delete: onDeleteBookmark == nil
                                        ? nil
                                        : { onDeleteBookmark?(bookmark.address) }
                                )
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

    // MARK: Long-press menu

    /// The long-press menu shared by a favorite card.
    @ViewBuilder
    private func pageMenu(
        address: String,
        openInNewTab: (() -> Void)?,
        delete: (() -> Void)?
    ) -> some View {
        Button {
            UIPasteboard.general.string = address
        } label: {
            Label("Copy URL", systemImage: "doc.on.doc")
        }
        if let openInNewTab {
            Button(action: openInNewTab) {
                Label("Open in New Tab", systemImage: "plus.square.on.square")
            }
        }
        if let delete {
            Divider()
            Button(role: .destructive, action: delete) {
                Label("Delete", systemImage: "trash")
            }
        }
    }

    private static func hostName(of url: URL?) -> String? {
        guard let host = url?.host, !host.isEmpty else { return nil }
        // Strip the www. prefix like the macOS grid's extractDomain so both
        // shells label the same site identically (www.example.com ->
        // example.com).
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }
}

// MARK: - Library switcher

/// Favorites / History segment control shared by the phone start page and the
/// tab-backed Library pages (`about:bookmarks` / `about:history`). Rendering it
/// above the page content lets the user switch between the two Library pages
/// without leaving the current tab.
struct PhoneLibrarySwitcher: View {
    enum Section: String, CaseIterable {
        case favorites = "Favorites"
        case history = "History"
    }

    /// Total height of the switcher, including its top padding and capsule.
    /// The label uses a fixed 13pt font, so this stays constant; the Library
    /// page uses it to clear the switcher overlaid on the page.
    static let overlayHeight: CGFloat = 50

    let selection: Section
    let onSelect: (Section) -> Void

    var body: some View {
        HStack(spacing: 4) {
            ForEach(Section.allCases, id: \.self) { candidate in
                let isSelected = candidate == selection
                Button {
                    guard candidate != selection else { return }
                    onSelect(candidate)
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
                .accessibilityAddTraits(isSelected ? .isSelected : [])
            }
        }
        .padding(4)
        .background(
            Capsule().fill(Color.primary.opacity(0.06))
        )
        .padding(.horizontal, 16)
        .padding(.top, 12)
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

            Text("Your favorites will appear here")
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
    let onOpen: (URL) -> Void

    @State private var icon: UIImage?
    /// Whether the fetched icon carries its own background. A transparent
    /// icon gets a light plate behind it so it stays legible; an icon with a
    /// background shows that background with nothing else behind it.
    @State private var iconIsTransparent = true

    private let plateSide: CGFloat = 60
    private let plateRadius: CGFloat = 14

    /// The icon is the tile's subject, inset on the plate rather than filling
    /// it: an upscaled favicon edge to edge blurs, and the tint has to stay
    /// visible behind the letter fallback. Matches the macOS start page tile.
    private var iconSide: CGFloat { (plateSide * 0.62).rounded() }

    var body: some View {
        VStack(spacing: 6) {
            ZStack {
                // Only transparent artwork needs a plate: a light grey field
                // keeps it readable. An icon that brings its own background
                // keeps it, so no plate is drawn behind.
                if icon == nil || iconIsTransparent {
                    RoundedRectangle(cornerRadius: plateRadius)
                        .fill(Color(uiColor: .systemGray5))
                }

                if let icon {
                    Image(uiImage: icon)
                        .resizable()
                        .interpolation(.high)
                        .aspectRatio(contentMode: .fit)
                        .frame(width: iconSide, height: iconSide)
                } else {
                    Text(String(name.prefix(1)).uppercased())
                        .font(.system(size: 22, weight: .medium))
                        .foregroundStyle(ActriumTheme.label)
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
                iconIsTransparent = true
                return
            }
            icon = await PhoneFaviconCache.shared.image(for: pageURL)
            if let icon {
                iconIsTransparent = Self.hasTransparentBackground(icon)
            }
        }
    }

    /// Samples the icon into a small bitmap and reports whether a meaningful
    /// share of it is see-through. A logo drawn on a transparent canvas
    /// leaves its corners and margins empty; an icon that ships a background
    /// covers the whole square, so almost no sample is transparent.
    private static func hasTransparentBackground(_ image: UIImage) -> Bool {
        guard let cgImage = image.cgImage else { return true }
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
