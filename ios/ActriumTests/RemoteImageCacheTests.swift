import XCTest
import UIKit
@testable import Actrium

final class RemoteImageCacheTests: XCTestCase {
    private static func makeSamplePNGData() -> Data {
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4))
        return renderer.pngData { ctx in
            UIColor.systemBlue.setFill()
            ctx.fill(CGRect(x: 0, y: 0, width: 4, height: 4))
        }
    }

    func testLoadingSameURLTwiceFetchesOnlyOnceAndServesSynchronously() async {
        let pngData = Self.makeSamplePNGData()
        let lock = NSLock()
        var fetchCount = 0

        let cache = RemoteImageCache { _ in
            lock.withLock { fetchCount += 1 }
            return pngData
        }

        let url = URL(string: "https://example.com/favicon.png")!
        XCTAssertNil(cache.cachedImage(for: url))

        let first = await cache.loadImage(for: url)
        XCTAssertNotNil(first)
        XCTAssertNotNil(cache.cachedImage(for: url))

        let second = await cache.loadImage(for: url)
        XCTAssertNotNil(second)

        let totalFetches = lock.withLock { fetchCount }
        XCTAssertEqual(totalFetches, 1)
    }

    func testConcurrentLoadsForSameURLCoalesceIntoSingleFetch() async {
        let pngData = Self.makeSamplePNGData()
        let lock = NSLock()
        var fetchCount = 0

        let cache = RemoteImageCache { _ in
            lock.withLock { fetchCount += 1 }
            try await Task.sleep(nanoseconds: 30_000_000)
            return pngData
        }

        let url = URL(string: "https://example.com/concurrent-icon.png")!
        async let a = cache.loadImage(for: url)
        async let b = cache.loadImage(for: url)
        let (imgA, imgB) = await (a, b)

        XCTAssertNotNil(imgA)
        XCTAssertNotNil(imgB)
        let totalFetches = lock.withLock { fetchCount }
        XCTAssertEqual(totalFetches, 1)
    }

    func testInvalidImageDataReturnsNilWithoutCaching() async {
        let cache = RemoteImageCache { _ in
            Data("not-an-image".utf8)
        }

        let url = URL(string: "https://example.com/corrupt.png")!
        let result = await cache.loadImage(for: url)
        XCTAssertNil(result)
        XCTAssertNil(cache.cachedImage(for: url))
    }
}
