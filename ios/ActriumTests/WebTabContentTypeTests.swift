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

        var finished: CheckedContinuation<Void, Never>?
        holder.onNavigationFinished = { _, _ in
            finished?.resume()
            finished = nil
        }

        let html = """
        <!doctype html>
        <html>
        <head><meta name="viewport" content="width=device-width, initial-scale=1"></head>
        <body style="margin:0;background:#ffffff;font-family:sans-serif;">
          <div id="fixedTop" style="position:fixed;top:0;left:0;right:0;height:44px;background:#f5f5f5;border-bottom:1px solid #ddd;color:#111;display:flex;align-items:center;padding:0 12px;z-index:10;">Baidu Sticky Search Bar</div>
          <div id="flowBody" style="padding-top:44px;">
            <div style="height:120px;background:#34c759;color:#fff;padding:12px;">BLOCK 1 (GREEN)</div>
            <div style="height:120px;background:#007aff;color:#fff;padding:12px;">BLOCK 2 (BLUE)</div>
            <div style="height:2500px;background:linear-gradient(#ff9500,#af52de);color:#fff;padding:12px;">BLOCK 3 (SCROLLED CONTENT)</div>
          </div>
        </body>
        </html>
        """
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            finished = continuation
            holder.webView.loadHTMLString(html, baseURL: URL(string: "https://mbd.baidu.com")!)
        }
        try await Task.sleep(nanoseconds: 200_000_000)

        // Scroll 180pt down so BLOCK 1 & BLOCK 2 scroll up underneath the fixed bar and status bar.
        holder.webView.scrollView.setContentOffset(CGPoint(x: 0, y: 180 - expectedTop), animated: false)
        holder.webView.layoutIfNeeded()
        let snapshot = try await holder.webView.takeSnapshot(configuration: nil)
        XCTAssertGreaterThan(snapshot.size.height, 0)
    }
}
