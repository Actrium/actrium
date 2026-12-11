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
}
