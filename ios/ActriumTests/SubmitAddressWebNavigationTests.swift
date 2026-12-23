import XCTest
@testable import Actrium

@MainActor
final class SubmitAddressWebNavigationTests: XCTestCase {
    func testSubmittingHTTPAddressConvertsTabToWebPage() {
        let guest = Tab(
            title: "Welcome",
            htmlContent: "<html></html>",
            unifiedScript: "/* welcome page shell */"
        )
        let viewModel = BrowserViewModel()
        viewModel.tabs = [guest]
        viewModel.currentTabId = guest.id

        viewModel.submitAddress("example.com")

        let tab = viewModel.tabs.first { $0.id == guest.id }
        XCTAssertNotNil(tab)
        XCTAssertTrue(tab?.isWebPage == true)
        XCTAssertEqual(tab?.url, URL(string: "https://example.com"))
        XCTAssertNil(tab?.htmlContent)
        XCTAssertNil(tab?.unifiedScript)
    }

    func testNavigateClearsGuestMarkersAndResetsNavigationStack() {
        let guest = Tab(
            title: "Realm",
            url: URL(string: "https://go.actrium.example/app/demo")!,
            appId: "demo",
            htmlContent: "<html></html>",
            unifiedScript: "script",
            guestExtractedPath: "/tmp/demo",
            guestEntry: "index.js"
        )
        let viewModel = BrowserViewModel()
        viewModel.tabs = [guest]
        viewModel.currentTabId = guest.id
        viewModel.recordVisitedURL(URL(string: "https://go.actrium.example/app/demo")!, for: guest.id)

        let target = URL(string: "https://example.com/article")!
        viewModel.navigateCurrentTabToWebURL(target)

        let tab = viewModel.tabs.first { $0.id == guest.id }
        XCTAssertEqual(tab?.url, target)
        XCTAssertEqual(tab?.title, "example.com")
        XCTAssertTrue(tab?.isWebPage == true)
        XCTAssertNil(tab?.appId)
        XCTAssertNil(tab?.unifiedScript)
        XCTAssertNil(tab?.guestExtractedPath)
        XCTAssertNil(tab?.guestEntry)
        XCTAssertTrue(viewModel.navigationURLs(for: guest.id).isEmpty)
        XCTAssertFalse(viewModel.canGoBack(for: guest.id))
        XCTAssertFalse(viewModel.canGoForward(for: guest.id))
    }

    func testResubmittingCurrentAddressKeepsWebHistoryState() {
        let url = URL(string: "https://example.com/page")!
        let web = Tab(title: "Example page", url: url)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [web]
        viewModel.currentTabId = web.id
        viewModel.webNavigationState[web.id] = WebTabNavigationState(
            isLoading: false,
            canGoBack: true,
            canGoForward: false
        )

        viewModel.navigateCurrentTabToWebURL(url)

        XCTAssertEqual(viewModel.webNavigationState[web.id]?.canGoBack, true)
        XCTAssertEqual(viewModel.tabs.first?.url, url)
        XCTAssertTrue(viewModel.tabs.first?.isWebPage == true)
    }

    func testWebViewHolderManagersAreWindowScoped() {
        let first = BrowserViewModel()
        let second = BrowserViewModel()

        XCTAssertFalse(first.webViewHolderManager === second.webViewHolderManager)
        withExtendedLifetime((first, second)) {}
    }

    func testAddressDisplayTextMatchesMacOSRules() throws {
        let viewModel = BrowserViewModel()

        // Loaded ACTR Realm instance shows its instance name (tab.title), not the actr:// URI.
        let realmTab = Tab(
            title: "Acme Chat",
            url: try XCTUnwrap(URL(string: "actr://acme.com/k7m2q9xh")),
            appId: "acme.chat",
            unifiedScript: "console.log('front')",
            guestExtractedPath: "/tmp/acme"
        )
        XCTAssertEqual(viewModel.addressDisplayText(for: realmTab), "Acme Chat")

        // Deferred/restored Realm tab also shows its instance name.
        let deferredRealmTab = Tab(
            title: "Acme Chat",
            url: try XCTUnwrap(URL(string: "actr://acme.com/k7m2q9xh"))
        )
        XCTAssertEqual(viewModel.addressDisplayText(for: deferredRealmTab), "Acme Chat")

        // Empty title on an ACTR tab falls back to its address so the capsule is not blank.
        let untitledRealmTab = Tab(
            title: "",
            url: try XCTUnwrap(URL(string: "actr://acme.com/k7m2q9xh"))
        )
        XCTAssertEqual(viewModel.addressDisplayText(for: untitledRealmTab), "actr://acme.com/k7m2q9xh")

        // Web pages show the host with a leading "www." stripped.
        let wwwWebTab = Tab(
            title: "Example Article",
            url: try XCTUnwrap(URL(string: "https://www.example.com/article"))
        )
        XCTAssertEqual(viewModel.addressDisplayText(for: wwwWebTab), "example.com")

        let plainWebTab = Tab(
            title: "Swift Docs",
            url: try XCTUnwrap(URL(string: "https://docs.swift.org/guide"))
        )
        XCTAssertEqual(viewModel.addressDisplayText(for: plainWebTab), "docs.swift.org")

        // System pages show their about: URL.
        let historyTab = Tab(
            title: "History",
            url: SystemTabType.history.aboutURL,
            systemTabType: .history
        )
        XCTAssertEqual(viewModel.addressDisplayText(for: historyTab), "about:history")

        let discoveryURL = try XCTUnwrap(URL(string: "about:actr-discovery/1234"))
        let discoveryTab = Tab(
            title: "ACTR Discovery",
            url: discoveryURL,
            systemTabType: .actrDiscovery
        )
        XCTAssertEqual(viewModel.addressDisplayText(for: discoveryTab), "about:actr-discovery/1234")

        // Start page returns empty string so the toolbar shows its placeholder.
        let startPageTab = Tab(title: "New Tab")
        XCTAssertEqual(viewModel.addressDisplayText(for: startPageTab), "")
    }
}
