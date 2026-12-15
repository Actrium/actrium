import XCTest
@testable import Actrium

@MainActor
final class WebTabPersistenceTests: XCTestCase {
    func testCommittingTheRequestedURLSchedulesASave() {
        let url = URL(string: "https://commit-\(UUID().uuidString.lowercased()).example/page")!
        let tab = Tab(title: "Web", url: url)
        let viewModel = BrowserViewModel()
        viewModel.tabs = [tab]
        viewModel.currentTabId = tab.id
        viewModel.tabSlotPositions[tab.id] = 0

        // The debounced save may already have run before WebKit committed, so
        // what persists at that point is the previous page (or no URL for a new
        // tab). Measure from here.
        let before = viewModel.scheduledSaveCount

        // The tab already displays the requested URL. Committing it must still
        // schedule persistence: a slow subresource can delay `didFinish`, and an
        // exit in that window must restore the committed page, not the old one.
        viewModel.handleWebURLChanged(tabId: tab.id, url: url)

        XCTAssertGreaterThan(
            viewModel.scheduledSaveCount,
            before,
            "Committing the requested URL must schedule a save even though tab.url already matches"
        )
    }
}
