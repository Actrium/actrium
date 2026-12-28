import SwiftUI
import UIKit

/// Process-wide in-memory image cache for remote tab and bookmark icons.
///
/// Backed by `NSCache` with in-flight request deduplication so lazy containers
/// (e.g. `LazyVGrid` in the tab switcher) render cached icons synchronously
/// without placeholder flicker or redundant fetches.
final class RemoteImageCache: @unchecked Sendable {
    static let shared = RemoteImageCache()
    private static let maximumImageBytes = 4 * 1024 * 1024

    typealias DataFetcher = @Sendable (URL) async throws -> Data

    private let cache = NSCache<NSURL, UIImage>()
    private let lock = NSLock()
    private var inFlight: [URL: Task<UIImage?, Never>] = [:]
    private let fetcher: DataFetcher

    init(fetcher: DataFetcher? = nil) {
        cache.countLimit = 256
        cache.totalCostLimit = 32 * 1024 * 1024
        if let fetcher {
            self.fetcher = fetcher
        } else {
            let configuration = URLSessionConfiguration.default
            configuration.requestCachePolicy = .returnCacheDataElseLoad
            let session = URLSession(configuration: configuration)
            self.fetcher = { url in
                var request = URLRequest(url: url)
                request.timeoutInterval = 12
                let (data, response) = try await session.data(for: request)
                if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
                    throw URLError(.badServerResponse)
                }
                guard data.count <= Self.maximumImageBytes else {
                    throw URLError(.dataLengthExceedsMaximum)
                }
                return data
            }
        }
    }

    func cachedImage(for url: URL) -> UIImage? {
        cache.object(forKey: url as NSURL)
    }

    func loadImage(for url: URL) async -> UIImage? {
        if let cached = cachedImage(for: url) {
            return cached
        }

        let task: Task<UIImage?, Never> = lock.withLock {
            if let existing = inFlight[url] {
                return existing
            }
            let created = Task<UIImage?, Never> {
                defer {
                    self.lock.withLock {
                        self.inFlight.removeValue(forKey: url)
                    }
                }
                do {
                    let data = try await self.fetcher(url)
                    guard let image = UIImage(data: data) else { return nil }
                    let pixelCost = Int(image.size.width * image.size.height * image.scale * image.scale * 4)
                    self.cache.setObject(image, forKey: url as NSURL, cost: max(pixelCost, data.count))
                    return image
                } catch {
                    return nil
                }
            }
            inFlight[url] = created
            return created
        }

        return await task.value
    }
}

/// Async remote image view backed by `RemoteImageCache`.
///
/// Renders synchronously from the in-memory cache when available so recycled
/// lazy views do not flash their placeholder on scroll or reopen.
struct CachedAsyncImage<Placeholder: View>: View {
    let url: URL
    let cache: RemoteImageCache
    let placeholder: () -> Placeholder

    @State private var loadedURL: URL?
    @State private var loadedImage: UIImage?

    init(
        url: URL,
        cache: RemoteImageCache = .shared,
        @ViewBuilder placeholder: @escaping () -> Placeholder
    ) {
        self.url = url
        self.cache = cache
        self.placeholder = placeholder
    }

    private var displayedImage: UIImage? {
        if let cached = cache.cachedImage(for: url) {
            return cached
        }
        return loadedURL == url ? loadedImage : nil
    }

    var body: some View {
        Group {
            if let image = displayedImage {
                Image(uiImage: image)
                    .resizable()
                    .scaledToFit()
            } else {
                placeholder()
            }
        }
        .task(id: url) {
            if let cached = cache.cachedImage(for: url) {
                loadedURL = url
                loadedImage = cached
                return
            }
            let fetched = await cache.loadImage(for: url)
            guard !Task.isCancelled else { return }
            loadedURL = url
            loadedImage = fetched
        }
    }
}
