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
}
