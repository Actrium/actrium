import SwiftUI
import Testing
@testable import Actrium

@MainActor
struct UnloadedFrontPreviewTests {
    @Test func onlyAnUnloadedOverviewCardReplacesItsSurface() {
        let id = UUID()
        #expect(UnloadedFrontPreview(tabId: id, title: "A", isOverview: false, isUnloaded: true) == nil)
        #expect(UnloadedFrontPreview(tabId: id, title: "A", isOverview: true, isUnloaded: false) == nil)
        #expect(UnloadedFrontPreview(tabId: id, title: "A", isOverview: true, isUnloaded: true) != nil)
    }

    @Test func unloadedCardDrawsAPlaceholderOrItsCachedImage() async throws {
        let tab = UUID()
        let preview = try #require(UnloadedFrontPreview(tabId: tab, title: "A", isOverview: true, isUnloaded: true))
        let renderer = ImageRenderer(content: preview.frame(width: 160, height: 100).environment(\.colorScheme, .light))
        func bitmap() throws -> NSBitmapImageRep {
            let cgImage = try #require(renderer.cgImage)
            return NSBitmapImageRep(cgImage: cgImage)
        }
        let placeholder = try bitmap()
        let background = try #require(placeholder.colorAt(x: 0, y: 0)?.usingColorSpace(.deviceRGB))
        let containsText = (8..<92).contains { y in
            (8..<152).contains { x in
                guard let color = placeholder.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { return false }
                return abs(color.redComponent - background.redComponent) > 0.1
            }
        }
        #expect(containsText)

        let cache = TabSnapshotCacheManager.shared
        defer { cache.invalidate(tabId: tab) }
        let image = NSImage(size: NSSize(width: 16, height: 10), flipped: false) { rect in
            NSColor.red.setFill()
            rect.fill()
            return true
        }
        cache.setSnapshot(image, for: tab)
        func isRed() throws -> Bool {
            let thumbnail = try bitmap()
            let center = try #require(thumbnail.colorAt(x: 80, y: 50)?.usingColorSpace(.deviceRGB))
            return center.redComponent - center.greenComponent > 0.5 && center.redComponent - center.blueComponent > 0.5
        }
        let deadline = ContinuousClock.now + .seconds(1)
        while try !isRed(), .now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(try isRed())
    }

    @Test func previewUsesTheLatestThumbnailAndFallsBackAfterInvalidation() throws {
        let tab = UUID()
        let cache = TabSnapshotCacheManager.shared
        defer { cache.invalidate(tabId: tab) }
        let preview = try #require(UnloadedFrontPreview(tabId: tab, title: "A", isOverview: true, isUnloaded: true))
        #expect(preview.thumbnail == nil)
        let first = NSImage(size: NSSize(width: 64, height: 48))
        cache.setSnapshot(first, for: tab)
        #expect(preview.thumbnail === first)
        let second = NSImage(size: NSSize(width: 80, height: 60))
        cache.setSnapshot(second, for: tab)
        #expect(preview.thumbnail === second)
        cache.invalidate(tabId: tab)
        #expect(preview.thumbnail == nil)
    }
}
