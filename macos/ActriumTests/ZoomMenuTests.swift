import AppKit
import XCTest
@testable import Actrium

@MainActor
final class ZoomMenuTests: XCTestCase {
    func testLaunchMenuTracksFocusedTabAndDispatchesWebShortcuts() throws {
        // Use the menu built during launch, before the first window had focus.
        let main = try XCTUnwrap(NSApp.mainMenu)
        let view = try XCTUnwrap(main.items.compactMap(\.submenu).first { $0.item(withTitle: "Actual Size") != nil })
        let target = try XCTUnwrap(view.item(withTitle: "Actual Size")?.target as? ZoomMenu)
        let delegate = try XCTUnwrap(target.delegate)
        let original = delegate.focusedViewModel
        let model = BrowserViewModel(saveBrowserSession: { _, _ in })
        let web = Tab(title: "Web", url: URL(string: "https://example.invalid"))
        let start = Tab(title: "Start", systemTabType: .startPage)
        let guest = Tab(title: "History", systemTabType: .history)
        defer {
            delegate.focusedViewModel = original
            WebViewHolderManager.shared.remove(tabId: web.id)
        }

        // Drive the same focus input as AppDelegate without taking desktop focus from other apps.
        delegate.focusedViewModel = nil
        try checkCommands(in: view, enabled: false)
        model.tabs = [web, start, guest]
        model.currentTabId = web.id
        delegate.focusedViewModel = model
        try checkCommands(in: view, enabled: false)
        let holder = WebViewHolderManager.shared.holder(for: web.id)
        try press("+", code: 24)
        XCTAssertEqual(holder.zoomLevel, 1.1, accuracy: 0.001)
        for id in [start.id, guest.id, nil, web.id] {
            model.currentTabId = id
            try checkCommands(in: view, enabled: id == web.id)
        }
        try checkFocusHandoff(delegate, menu: view)
        try press("-", code: 27)
        XCTAssertEqual(holder.zoomLevel, 1, accuracy: 0.001)
        holder.zoomLevel = 1.5
        try press("0", code: 29)
        XCTAssertEqual(holder.zoomLevel, 1, accuracy: 0.001)
    }

    private func checkFocusHandoff(_ delegate: AppDelegate, menu: NSMenu) throws {
        let previous = delegate.focusedViewModel
        weak var secondary: BrowserViewModel?
        try autoreleasepool {
            let other = BrowserViewModel(saveBrowserSession: { _, _ in })
            secondary = other
            delegate.focusedViewModel = other
            try checkCommands(in: menu, enabled: false)
            delegate.focusedViewModel = previous
        }
        XCTAssertNil(secondary, "Menu validation must not retain the previous window model")
    }

    private func checkCommands(in menu: NSMenu, enabled: Bool) throws {
        menu.update()
        for title in ["Zoom in.", "Zoom Out", "Actual Size"] {
            XCTAssertEqual(try XCTUnwrap(menu.item(withTitle: title)).isEnabled, enabled, title)
        }
    }

    private func press(_ key: String, code: UInt16) throws {
        let event = try XCTUnwrap(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: .command,
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: 0,
            context: nil, characters: key, charactersIgnoringModifiers: key, isARepeat: false, keyCode: code
        ))
        XCTAssertTrue(NSApp.mainMenu?.performKeyEquivalent(with: event) == true)
    }
}
