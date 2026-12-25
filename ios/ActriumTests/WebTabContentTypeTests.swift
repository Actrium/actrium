import WebKit
import XCTest
@testable import Actrium

@MainActor
final class WebTabContentTypeTests: XCTestCase {
    func testAddressSecurityVisibility() {
        XCTAssertFalse(Tab(title: "Home").showsAddressSecurity)
        XCTAssertFalse(Tab(title: "History", url: URL(string: "about:history"), systemTabType: .history).showsAddressSecurity)
        for address in ["http://example.com", "https://example.com"] {
            XCTAssertFalse(Tab(title: "Web", url: URL(string: address)).showsAddressSecurity)
        }
        var app = Tab(title: "App", url: URL(string: "actr://realm.example/app"))
        XCTAssertFalse(app.showsAddressSecurity)
        app.unifiedScript = "guest"
        XCTAssertTrue(app.showsAddressSecurity)
        app.url = URL(fileURLWithPath: "/tmp/sample.actr")
        XCTAssertTrue(app.showsAddressSecurity)
        app.url = URL(string: "https://example.com")
        XCTAssertFalse(app.showsAddressSecurity)
    }

    func testHTTPAndHTTPSURLsAreWebPages() {
        let http = Tab(title: "Example", url: URL(string: "http://example.com")!)
        let https = Tab(title: "Example", url: URL(string: "https://example.com/path")!)

        XCTAssertTrue(http.isWebPage)
        XCTAssertTrue(https.isWebPage)
    }

    func testTabWithoutURLIsNotAWebPage() {
        let blank = Tab(title: "New Tab")

        XCTAssertFalse(blank.isWebPage)
        XCTAssertFalse(blank.hasGuestRuntime)
    }

    func testSystemTabIsNeverAWebPage() {
        let tab = Tab(
            title: "History",
            url: URL(string: "https://example.com")!,
            systemTabType: .history
        )

        XCTAssertFalse(tab.isWebPage)
    }

    func testWelcomeTabWithHTMLAndScriptIsNotAWebPage() {
        let tab = Tab(
            title: "Welcome",
            url: URL(string: "https://example.com")!,
            htmlContent: "<html></html>",
            unifiedScript: "/* welcome page shell */"
        )

        XCTAssertTrue(tab.hasGuestRuntime)
        XCTAssertFalse(tab.isWebPage)
    }

    func testGuestRuntimeMarkersKeepTabsOutOfTheWebPath() {
        let guestMarkers: [(String, (inout Tab) -> Void)] = [
            ("unifiedScript", { $0.unifiedScript = "script" }),
            ("leftPanelScript", { $0.leftPanelScript = "left" }),
            ("rightPanelScript", { $0.rightPanelScript = "right" }),
            ("guestScript", { $0.guestScript = "guest" }),
            ("guestExtractedPath", { $0.guestExtractedPath = "/tmp/guest" }),
            ("capabilityManifestJSON", { $0.capabilityManifestJSON = "{}" }),
            ("guestEntry", { $0.guestEntry = "index.js" }),
            ("htmlContent", { $0.htmlContent = "<html></html>" }),
        ]

        for (name, applyMarker) in guestMarkers {
            var tab = Tab(title: "Guest", url: URL(string: "https://go.actrium.example/app/demo")!)
            applyMarker(&tab)
            XCTAssertFalse(tab.isWebPage, "\(name) should keep the tab in the RN pool")
        }
    }

    func testACTRAndCustomSchemeURLsAreNotWebPages() {
        let actr = Tab(title: "Realm", url: URL(string: "actr://example.actr")!)
        let custom = Tab(title: "Custom", url: URL(string: "myapp://host/path")!)

        XCTAssertFalse(actr.isWebPage)
        XCTAssertFalse(custom.isWebPage)
    }

    func testPersistedWebTabRestoresAsWebPage() throws {
        let original = Tab(title: "Example", url: URL(string: "https://example.com/article")!)
        let data = try JSONEncoder().encode(PersistedTab(from: original))
        let decoded = try JSONDecoder().decode(PersistedTab.self, from: data)

        let restored = Tab(
            id: decoded.id,
            title: decoded.title,
            icon: decoded.icon,
            url: decoded.appUrl,
            appId: decoded.appId,
            hasUnreadMessage: decoded.hasUnreadMessage,
            isBookmarked: decoded.isBookmarked,
            status: decoded.status,
            scrollOffsets: decoded.scrollOffsets ?? [:]
        )

        XCTAssertTrue(restored.isWebPage)
        XCTAssertEqual(restored.url, original.url)
    }

    func testResolveAddressAcceptsHTTPHostsAndRejectsSearchText() {
        XCTAssertEqual(
            BrowserViewModel.resolveAddress("https://example.com/path"),
            URL(string: "https://example.com/path")
        )
        XCTAssertEqual(
            BrowserViewModel.resolveAddress("example.com"),
            URL(string: "https://example.com")
        )
        XCTAssertEqual(
            BrowserViewModel.resolveAddress("localhost:8080"),
            URL(string: "https://localhost:8080")
        )
        XCTAssertNil(BrowserViewModel.resolveAddress("hello world"))
        XCTAssertNil(BrowserViewModel.resolveAddress("singleword"))
    }

    func testIsBrowserPageURLOnlyAcceptsHTTPAndHTTPS() {
        XCTAssertTrue(BrowserDataRepository.isBrowserPageURL(URL(string: "http://example.com")!))
        XCTAssertTrue(BrowserDataRepository.isBrowserPageURL(URL(string: "https://example.com")!))
        XCTAssertFalse(BrowserDataRepository.isBrowserPageURL(URL(string: "actr://example.actr")!))
        XCTAssertFalse(BrowserDataRepository.isBrowserPageURL(URL(string: "file:///tmp/index.html")!))
    }

    func testPhoneFullBleedWebViewKeepsFixedTopHeaderBelowStatusBar() async throws {
        guard UIDevice.current.userInterfaceIdiom == .phone else { return }
        let holder = WKWebViewHolder(processPool: nil)
        let window = try XCTUnwrap(
            UIApplication.shared.connectedScenes
                .compactMap { $0 as? UIWindowScene }
                .flatMap(\.windows)
                .first
        )
        holder.webView.frame = window.bounds
        window.addSubview(holder.webView)
        defer {
            holder.webView.removeFromSuperview()
            holder.teardown()
        }
        holder.webView.layoutIfNeeded()

        let expectedTop = max(
            window.safeAreaInsets.top,
            window.windowScene?.statusBarManager?.statusBarFrame.height ?? 0
        )
        XCTAssertGreaterThan(expectedTop, 20)
        XCTAssertEqual(holder.webView.scrollView.contentInset.top, expectedTop, accuracy: 0.5)
        if #available(iOS 26.0, *) {
            XCTAssertEqual(holder.webView.obscuredContentInsets.top, expectedTop, accuracy: 0.5)
        }

        let navigationFinished = expectation(description: "HTML navigation finishes")
        holder.onNavigationFinished = { _, _ in
            navigationFinished.fulfill()
        }

        let html = """
        <!doctype html>
        <html>
        <head><meta name="viewport" content="width=device-width, initial-scale=1"></head>
        <body style="margin:0;background:#ffffff;font-family:sans-serif;">
          <div id="fixedTop" style="position:fixed;top:0;left:0;right:0;height:44px;background:#ffffff;z-index:10;">
            <div id="headerMarker" style="margin:0 40px;height:44px;background:#ff0000;"></div>
          </div>
          <div id="flowBody" style="padding-top:44px;">
            <div style="height:120px;background:#34c759;color:#fff;padding:12px;">BLOCK 1 (GREEN)</div>
            <div style="height:120px;background:#007aff;color:#fff;padding:12px;">BLOCK 2 (BLUE)</div>
            <div style="height:2500px;background:linear-gradient(#007aff,#34c759);color:#fff;padding:12px;">BLOCK 3 (SCROLLED CONTENT)</div>
          </div>
        </body>
        </html>
        """
        XCTAssertNotNil(
            holder.webView.loadHTMLString(html, baseURL: URL(string: "https://mbd.baidu.com")!)
        )
        await fulfillment(of: [navigationFinished], timeout: 5.0)
        try await Task.sleep(nanoseconds: 200_000_000)

        // Scroll 180pt down so BLOCK 1 & BLOCK 2 scroll up underneath the fixed bar and status bar.
        holder.webView.scrollView.setContentOffset(CGPoint(x: 0, y: 180 - expectedTop), animated: false)
        holder.webView.layoutIfNeeded()
        let config = WKSnapshotConfiguration()
        config.rect = holder.webView.bounds
        let snapshot = try await holder.webView.takeSnapshot(configuration: config)
        XCTAssertGreaterThan(snapshot.size.height, 0)

        let firstRedRow = try XCTUnwrap(
            firstMatchingRow(in: snapshot) { r, g, b in r >= 220 && g <= 40 && b <= 40 },
            "Expected solid #ff0000 fixed header marker to be visible in the snapshot"
        )
        let headerTopPt = CGFloat(firstRedRow) / snapshot.scale
        XCTAssertEqual(
            headerTopPt,
            expectedTop,
            accuracy: 2.0,
            "Fixed header upper edge should align with expectedTop (\(expectedTop)pt), not y=0"
        )
    }

    private func firstMatchingRow(
        in image: UIImage,
        predicate: (UInt8, UInt8, UInt8) -> Bool
    ) -> Int? {
        guard let cgImage = image.cgImage else { return nil }
        let width = cgImage.width
        let height = cgImage.height
        guard width > 0, height > 0 else { return nil }

        let bytesPerPixel = 4
        let bytesPerRow = width * bytesPerPixel
        var pixels = [UInt8](repeating: 0, count: height * bytesPerRow)
        guard let context = CGContext(
            data: &pixels,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: bytesPerRow,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        ) else {
            return nil
        }
        context.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))

        let sampleX = width / 2
        for y in 0..<height {
            let offset = y * bytesPerRow + sampleX * bytesPerPixel
            if predicate(pixels[offset], pixels[offset + 1], pixels[offset + 2]) {
                return y
            }
        }
        return nil
    }
}
