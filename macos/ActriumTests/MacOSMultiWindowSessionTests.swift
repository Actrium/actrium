import AppKit
import XCTest
@testable import Actrium

@MainActor
final class MacOSMultiWindowSessionTests: XCTestCase {

    private func makeTempStore() throws -> (store: MacOSWindowSessionStore, dir: URL) {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("actrium-multi-window-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let store = MacOSWindowSessionStore(
            fileURL: dir.appendingPathComponent("macos-window-session.json", isDirectory: false)
        )
        return (store, dir)
    }

    private func makeController(
        urls: [String],
        activeIndex: Int = 0,
        frame: NSRect
    ) throws -> MainWindowController {
        let vm = BrowserViewModel(saveBrowserSession: { _, _ in })
        vm.tabs = try urls.enumerated().map { idx, address in
            Tab(title: "Tab \(idx)", url: try XCTUnwrap(URL(string: address)))
        }
        vm.tabSlotPositions = Dictionary(
            uniqueKeysWithValues: vm.tabs.enumerated().map { ($1.id, $0) }
        )
        vm.currentTabId = vm.tabs[activeIndex].id
        return MainWindowController(
            viewModel: vm,
            historyVM: HistoryViewModel(),
            bookmarkVM: BookmarkViewModel(),
            initialFrame: frame
        )
    }

    func testQuitRestoresAllOpenWindowsWithTabsAndFrames() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let screenFrame = NSRect(x: 0, y: 0, width: 1920, height: 1080)
        let frameA = NSRect(x: 60, y: 100, width: 900, height: 700)
        let frameB = NSRect(x: 980, y: 120, width: 840, height: 680)

        let firstLaunch = AppDelegate()
        firstLaunch.windowSessionStore = store

        let winA = try makeController(
            urls: ["https://one.example/", "https://two.example/"],
            activeIndex: 1,
            frame: frameA
        )
        let winB = try makeController(
            urls: ["https://three.example/"],
            activeIndex: 0,
            frame: frameB
        )
        firstLaunch.registerWindowController(winA)
        firstLaunch.assignSessionOwnership(to: winB.viewModel, isLaunchRestoreWindow: false)
        firstLaunch.registerWindowController(winB)
        firstLaunch.focusedViewModel = winB.viewModel

        // Simulate ⌘Q: applicationShouldTerminate persists all open windows,
        // and any windowWillClose fired during shutdown must not shrink it.
        XCTAssertEqual(firstLaunch.applicationShouldTerminate(NSApp), .terminateNow)
        winB.windowWillClose(Notification(name: NSWindow.willCloseNotification, object: winB.window))
        winA.windowWillClose(Notification(name: NSWindow.willCloseNotification, object: winA.window))

        // Relaunch into a fresh AppDelegate.
        let relaunch = AppDelegate()
        relaunch.windowSessionStore = store
        relaunch.restoreLaunchWindowsOrCreateDefault(visibleFrames: [screenFrame], showWindows: false)
        defer {
            relaunch.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }

        XCTAssertEqual(relaunch.activeWindowControllers.count, 2)

        let restoredA = relaunch.activeWindowControllers[0]
        XCTAssertEqual(
            restoredA.viewModel.tabs.compactMap { $0.url?.absoluteString },
            ["https://one.example/", "https://two.example/"]
        )
        XCTAssertEqual(restoredA.viewModel.currentTab?.url?.absoluteString, "https://two.example/")
        XCTAssertEqual(restoredA.window?.frame, frameA)
        XCTAssertTrue(restoredA.viewModel.ownsSessionPersistence)

        let restoredB = relaunch.activeWindowControllers[1]
        XCTAssertEqual(
            restoredB.viewModel.tabs.compactMap { $0.url?.absoluteString },
            ["https://three.example/"]
        )
        XCTAssertEqual(restoredB.window?.frame, frameB)
        XCTAssertFalse(restoredB.viewModel.ownsSessionPersistence)
        XCTAssertTrue(relaunch.focusedViewModel === restoredB.viewModel)
    }

    func testManuallyClosedWindowIsNotRestoredOnRelaunch() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let screenFrame = NSRect(x: 0, y: 0, width: 1920, height: 1080)
        let frameA = NSRect(x: 80, y: 120, width: 900, height: 700)
        let frameB = NSRect(x: 980, y: 120, width: 840, height: 680)

        let firstLaunch = AppDelegate()
        firstLaunch.windowSessionStore = store

        let winA = try makeController(urls: ["https://keep.example/"], frame: frameA)
        let winB = try makeController(urls: ["https://closed.example/"], frame: frameB)
        firstLaunch.registerWindowController(winA)
        firstLaunch.assignSessionOwnership(to: winB.viewModel, isLaunchRestoreWindow: false)
        firstLaunch.registerWindowController(winB)

        // User manually closes Window B before quitting.
        winB.windowWillClose(Notification(name: NSWindow.willCloseNotification, object: winB.window))
        XCTAssertEqual(firstLaunch.applicationShouldTerminate(NSApp), .terminateNow)
        winA.windowWillClose(Notification(name: NSWindow.willCloseNotification, object: winA.window))

        let relaunch = AppDelegate()
        relaunch.windowSessionStore = store
        relaunch.restoreLaunchWindowsOrCreateDefault(visibleFrames: [screenFrame], showWindows: false)
        defer {
            relaunch.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }

        XCTAssertEqual(relaunch.activeWindowControllers.count, 1)
        XCTAssertEqual(
            relaunch.activeWindowControllers[0].viewModel.tabs.compactMap { $0.url?.absoluteString },
            ["https://keep.example/"]
        )
        XCTAssertEqual(relaunch.activeWindowControllers[0].window?.frame, frameA)
    }

    func testManuallyClosingAllWindowsOpensSingleFreshWindowOnRelaunch() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let screenFrame = NSRect(x: 0, y: 0, width: 1920, height: 1080)
        let firstLaunch = AppDelegate()
        firstLaunch.windowSessionStore = store

        let winA = try makeController(
            urls: ["https://closed-only.example/"],
            frame: NSRect(x: 100, y: 100, width: 900, height: 700)
        )
        firstLaunch.registerWindowController(winA)
        winA.windowWillClose(Notification(name: NSWindow.willCloseNotification, object: winA.window))
        XCTAssertEqual(firstLaunch.applicationShouldTerminate(NSApp), .terminateNow)

        let relaunch = AppDelegate()
        relaunch.windowSessionStore = store
        relaunch.restoreLaunchWindowsOrCreateDefault(visibleFrames: [screenFrame], showWindows: false)
        defer {
            relaunch.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }

        XCTAssertEqual(relaunch.activeWindowControllers.count, 1)
        XCTAssertEqual(relaunch.activeWindowControllers[0].viewModel.tabs.count, 1)
        XCTAssertEqual(relaunch.activeWindowControllers[0].viewModel.tabs[0].systemTabType, .startPage)
    }

    func testOffScreenFrameIsClampedToAvailableScreen() throws {
        let visible = NSRect(x: 0, y: 0, width: 1440, height: 900)
        let offScreen = WindowFrameRect(x: 5000, y: 2000, width: 1600, height: 1000)

        let clamped = try XCTUnwrap(offScreen.clamped(to: [visible]))
        XCTAssertEqual(clamped.width, 1440)
        XCTAssertEqual(clamped.height, 900)
        XCTAssertTrue(visible.contains(clamped))
    }
}
