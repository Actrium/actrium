import AppKit
import SwiftUI
import XCTest
@testable import Actrium

@MainActor
final class StartPageAppearanceTests: XCTestCase {

    func testIconPlateAndBackgroundTrackSwiftUIColorSchemeIndependentlyOfCachedAppAppearance() throws {
        let app = NSApplication.shared
        let originalAppearance = app.appearance
        defer { app.appearance = originalAppearance }

        // Pin NSApp.appearance to Light while evaluating Dark SwiftUI colorScheme
        // (and vice versa) to ensure Start Page tiles track SwiftUI's live
        // colorScheme environment rather than a stale NSApp.effectiveAppearance read.
        app.appearance = NSAppearance(named: .aqua)
        let darkPlate = try XCTUnwrap(NSColor(StartPageColors.iconPlate(for: .dark)).usingColorSpace(.sRGB))
        let darkBg = try XCTUnwrap(NSColor(StartPageColors.background(for: .dark)).usingColorSpace(.sRGB))
        XCTAssertLessThan(darkPlate.redComponent, 0.30)
        XCTAssertLessThan(darkBg.redComponent, 0.25)

        app.appearance = NSAppearance(named: .darkAqua)
        let lightPlate = try XCTUnwrap(NSColor(StartPageColors.iconPlate(for: .light)).usingColorSpace(.sRGB))
        let lightBg = try XCTUnwrap(NSColor(StartPageColors.background(for: .light)).usingColorSpace(.sRGB))
        XCTAssertGreaterThan(lightPlate.redComponent, 0.85)
        XCTAssertGreaterThan(lightBg.redComponent, 0.95)
    }

    func testFavoritesAndHistoryGridsUpdateIconTilesAcrossColorSchemeChanges() throws {
        let bookmark = Bookmark(
            title: "Alpha",
            appURL: URL(string: "actr://realm.example/app-alpha")
        )
        let favoritesView = FavoritesGrid(
            bookmarks: [bookmark],
            tabGroups: [],
            onSelect: { _ in },
            onOpenInNewTab: nil,
            onOpenInNewWindow: nil,
            onOpenInNewTabGroup: nil,
            onOpenInTabGroup: nil,
            onDelete: nil
        )
        .frame(width: 80, height: 110)

        let lightFavIcon = try renderCGImage(favoritesView.environment(\.colorScheme, .light))
        let darkFavIcon = try renderCGImage(favoritesView.environment(\.colorScheme, .dark))
        XCTAssertGreaterThan(tileCenterLuminance(of: lightFavIcon), 0.70)
        XCTAssertLessThan(tileCenterLuminance(of: darkFavIcon), 0.40)

        let historyItem = HistoryItem(
            title: "Beta",
            appURL: URL(string: "actr://realm.example/app-beta")
        )
        let historyView = HistoryGrid(
            items: [historyItem],
            tabGroups: [],
            onSelect: { _ in },
            onOpenInNewTab: nil,
            onOpenInNewWindow: nil,
            onOpenInNewTabGroup: nil,
            onOpenInTabGroup: nil,
            onDelete: nil
        )
        .frame(width: 70, height: 100)

        let lightHistoryIcon = try renderCGImage(historyView.environment(\.colorScheme, .light))
        let darkHistoryIcon = try renderCGImage(historyView.environment(\.colorScheme, .dark))
        XCTAssertGreaterThan(tileCenterLuminance(of: lightHistoryIcon), 0.70)
        XCTAssertLessThan(tileCenterLuminance(of: darkHistoryIcon), 0.40)
    }

    func testStartPageFavoritesAndHistoryIconsReRenderAcrossColorSchemeChanges() throws {
        let bookmark = Bookmark(
            title: "Alpha",
            appURL: URL(string: "actr://realm.example/app-alpha")
        )
        let history = HistoryItem(
            title: "Beta",
            appURL: URL(string: "actr://realm.example/app-beta")
        )

        let baseView = StartPageView(
            bookmarks: [bookmark],
            recentHistory: [history],
            containerSize: CGSize(width: 600, height: 420),
            isCompactMode: false,
            onNavigate: { _ in }
        )
        .frame(width: 600, height: 420)

        let lightImage = try renderCGImage(baseView.environment(\.colorScheme, .light))
        let darkImage = try renderCGImage(baseView.environment(\.colorScheme, .dark))

        // Both Favorites and History tiles must change rendered pixel luminance
        // across Light <-> Dark colorScheme switches.
        let lightLuminance = averageLuminance(of: lightImage)
        let darkLuminance = averageLuminance(of: darkImage)
        XCTAssertGreaterThan(lightLuminance, 0.80)
        XCTAssertLessThan(darkLuminance, 0.30)
    }

    private func renderCGImage<V: View>(_ view: V) throws -> CGImage {
        let renderer = ImageRenderer(content: view)
        renderer.scale = 1.0
        return try XCTUnwrap(renderer.cgImage)
    }

    private func averageLuminance(of image: CGImage) -> Double {
        let width = 32
        let height = 32
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        guard let context = CGContext(
            data: &pixels,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            return 0
        }
        context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))

        var sum = 0.0
        let sampleCount = Double(width * height)
        for idx in stride(from: 0, to: pixels.count, by: 4) {
            let r = Double(pixels[idx]) / 255.0
            let g = Double(pixels[idx + 1]) / 255.0
            let b = Double(pixels[idx + 2]) / 255.0
            sum += 0.2126 * r + 0.7152 * g + 0.0722 * b
        }
        return sum / sampleCount
    }

    /// Samples the upper icon-tile region (excluding the lower title caption)
    /// of a rendered FavoriteItem or HistoryGridItem grid cell.
    private func tileCenterLuminance(of image: CGImage) -> Double {
        let cropRect = CGRect(
            x: Double(image.width) * 0.25,
            y: Double(image.height) * 0.12,
            width: Double(image.width) * 0.50,
            height: Double(image.height) * 0.35
        ).integral
        guard let cropped = image.cropping(to: cropRect) else { return 0 }
        return averageLuminance(of: cropped)
    }
}
