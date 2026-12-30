import AppKit
import XCTest
@testable import Actrium

@MainActor
final class MacOSMultiWindowSessionTests: XCTestCase {

    private struct RecordedSessionWrite: Equatable {
        let urls: [String]
        let activeURL: String?
    }

    private func makeTempStore() throws -> (store: MacOSWindowSessionStore, dir: URL) {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("actrium-multi-window-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let store = MacOSWindowSessionStore(
            fileURL: dir.appendingPathComponent("macos-window-session.json", isDirectory: false)
        )
        return (store, dir)
    }

    private func makeIsolatedAppDelegate(
        store: MacOSWindowSessionStore,
        onSaveBrowserSession: @escaping ([Tab], UUID?) -> Void = { _, _ in }
    ) -> AppDelegate {
        let appDelegate = AppDelegate()
        appDelegate.windowSessionStore = store
        appDelegate.makeBrowserViewModel = {
            BrowserViewModel(saveBrowserSession: onSaveBrowserSession)
        }
        return appDelegate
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

        let firstLaunch = makeIsolatedAppDelegate(store: store)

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

        // Relaunch into a fresh AppDelegate with an isolated in-memory session recorder
        // so restoreSessionIfNeeded never writes fixture tabs to BrowserDataRepository.shared.
        var relaunchWrites: [RecordedSessionWrite] = []
        let relaunch = makeIsolatedAppDelegate(store: store) { tabs, currentTabId in
            let activeURL = tabs.first { $0.id == currentTabId }?.url?.absoluteString
            relaunchWrites.append(
                RecordedSessionWrite(
                    urls: tabs.compactMap { $0.url?.absoluteString },
                    activeURL: activeURL
                )
            )
        }
        relaunch.restoreLaunchWindowsOrCreateDefault(visibleFrames: [screenFrame], showWindows: false)
        defer {
            relaunch.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }

        XCTAssertEqual(relaunch.activeWindowControllers.count, 2)
        XCTAssertEqual(
            relaunchWrites,
            [
                RecordedSessionWrite(
                    urls: ["https://one.example/", "https://two.example/"],
                    activeURL: "https://two.example/"
                )
            ]
        )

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

    func testSettingsFocusAtQuitPreservesLastActiveBrowserWindow() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let screenFrame = NSRect(x: 0, y: 0, width: 1920, height: 1080)
        let frameA = NSRect(x: 60, y: 100, width: 900, height: 700)
        let frameB = NSRect(x: 980, y: 120, width: 840, height: 680)

        let firstLaunch = makeIsolatedAppDelegate(store: store)
        firstLaunch.installWindowFocusObservers()

        let winA = try makeController(urls: ["https://window-a.example/"], frame: frameA)
        let winB = try makeController(urls: ["https://window-b.example/"], frame: frameB)
        firstLaunch.registerWindowController(winA)
        firstLaunch.assignSessionOwnership(to: winB.viewModel, isLaunchRestoreWindow: false)
        firstLaunch.registerWindowController(winB)

        let windowA = try XCTUnwrap(winA.window)
        let windowB = try XCTUnwrap(winB.window)
        let settingsWindow = NSWindow(
            contentRect: NSRect(x: 400, y: 300, width: 520, height: 420),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: true
        )

        // Focus A, then focus B, then make Settings key so no browser window is key.
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: windowA)
        RunLoop.main.run(until: Date())
        XCTAssertTrue(firstLaunch.focusedViewModel === winA.viewModel)

        NotificationCenter.default.post(name: NSWindow.didResignKeyNotification, object: windowA)
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: windowB)
        RunLoop.main.run(until: Date())
        XCTAssertTrue(firstLaunch.focusedViewModel === winB.viewModel)
        XCTAssertTrue(firstLaunch.lastFocusedBrowserViewModel === winB.viewModel)

        NotificationCenter.default.post(name: NSWindow.didResignKeyNotification, object: windowB)
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: settingsWindow)
        RunLoop.main.run(until: Date())
        XCTAssertNil(firstLaunch.focusedViewModel)
        XCTAssertTrue(firstLaunch.lastFocusedBrowserViewModel === winB.viewModel)

        XCTAssertEqual(firstLaunch.applicationShouldTerminate(NSApp), .terminateNow)

        let relaunch = makeIsolatedAppDelegate(store: store)
        relaunch.restoreLaunchWindowsOrCreateDefault(visibleFrames: [screenFrame], showWindows: false)
        defer {
            relaunch.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }

        XCTAssertEqual(relaunch.activeWindowControllers.count, 2)
        XCTAssertTrue(relaunch.focusedViewModel === relaunch.activeWindowControllers[1].viewModel)
    }

    func testManuallyClosedWindowIsNotRestoredOnRelaunch() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let screenFrame = NSRect(x: 0, y: 0, width: 1920, height: 1080)
        let frameA = NSRect(x: 80, y: 120, width: 900, height: 700)
        let frameB = NSRect(x: 980, y: 120, width: 840, height: 680)

        let firstLaunch = makeIsolatedAppDelegate(store: store)

        let winA = try makeController(urls: ["https://keep.example/"], frame: frameA)
        let winB = try makeController(urls: ["https://closed.example/"], frame: frameB)
        firstLaunch.registerWindowController(winA)
        firstLaunch.assignSessionOwnership(to: winB.viewModel, isLaunchRestoreWindow: false)
        firstLaunch.registerWindowController(winB)

        // User manually closes Window B before quitting.
        winB.windowWillClose(Notification(name: NSWindow.willCloseNotification, object: winB.window))
        XCTAssertEqual(firstLaunch.applicationShouldTerminate(NSApp), .terminateNow)
        winA.windowWillClose(Notification(name: NSWindow.willCloseNotification, object: winA.window))

        let relaunch = makeIsolatedAppDelegate(store: store)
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
        let firstLaunch = makeIsolatedAppDelegate(store: store)

        let winA = try makeController(
            urls: ["https://closed-only.example/"],
            frame: NSRect(x: 100, y: 100, width: 900, height: 700)
        )
        firstLaunch.registerWindowController(winA)
        winA.windowWillClose(Notification(name: NSWindow.willCloseNotification, object: winA.window))
        XCTAssertEqual(firstLaunch.applicationShouldTerminate(NSApp), .terminateNow)

        let relaunch = makeIsolatedAppDelegate(store: store)
        relaunch.restoreLaunchWindowsOrCreateDefault(visibleFrames: [screenFrame], showWindows: false)
        defer {
            relaunch.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }

        XCTAssertEqual(relaunch.activeWindowControllers.count, 1)
        XCTAssertEqual(relaunch.activeWindowControllers[0].viewModel.tabs.count, 1)
        XCTAssertEqual(relaunch.activeWindowControllers[0].viewModel.tabs[0].systemTabType, .startPage)
        XCTAssertTrue(relaunch.focusedViewModel === relaunch.activeWindowControllers[0].viewModel)
    }

    func testNewTabShortcutWorksImmediatelyOnFreshLaunchAndIgnoresAuxiliaryWindows() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let screenFrame = NSRect(x: 0, y: 0, width: 1920, height: 1080)
        let appDelegate = makeIsolatedAppDelegate(store: store)
        appDelegate.restoreLaunchWindowsOrCreateDefault(visibleFrames: [screenFrame], showWindows: false)
        defer {
            appDelegate.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }

        let initialController = try XCTUnwrap(appDelegate.activeWindowControllers.first)
        let browserWindow = try XCTUnwrap(initialController.window)
        XCTAssertTrue(appDelegate.focusedViewModel === initialController.viewModel)
        XCTAssertEqual(initialController.viewModel.tabs.count, 1)

        // Even if focusedViewModel was momentarily cleared during launch activation
        // before WindowServer delivered didBecomeKeyNotification, Command-T on the
        // browser window still creates a new tab immediately without opening File menu.
        appDelegate.focusedViewModel = nil
        let browserCmdT = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: .command,
                timestamp: 0,
                windowNumber: browserWindow.windowNumber,
                context: nil,
                characters: "t",
                charactersIgnoringModifiers: "t",
                isARepeat: false,
                keyCode: 17
            )
        )
        XCTAssertTrue(
            appDelegate.handleNewTabShortcutIfEligible(browserCmdT, keyWindow: nil, modalWindow: nil)
        )
        XCTAssertEqual(initialController.viewModel.tabs.count, 2)
        XCTAssertTrue(appDelegate.focusedViewModel === initialController.viewModel)

        // Command-Shift-T or Command-T inside a non-browser window (e.g. Settings) must not be hijacked.
        let browserCmdShiftT = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [.command, .shift],
                timestamp: 0,
                windowNumber: browserWindow.windowNumber,
                context: nil,
                characters: "T",
                charactersIgnoringModifiers: "T",
                isARepeat: false,
                keyCode: 17
            )
        )
        XCTAssertFalse(
            appDelegate.handleNewTabShortcutIfEligible(browserCmdShiftT, keyWindow: nil, modalWindow: nil)
        )
        XCTAssertEqual(initialController.viewModel.tabs.count, 2)

        let settingsWindow = NSWindow(
            contentRect: NSRect(x: 300, y: 200, width: 480, height: 360),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        let settingsCmdT = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: .command,
                timestamp: 0,
                windowNumber: settingsWindow.windowNumber,
                context: nil,
                characters: "t",
                charactersIgnoringModifiers: "t",
                isARepeat: false,
                keyCode: 17
            )
        )
        XCTAssertFalse(
            appDelegate.handleNewTabShortcutIfEligible(settingsCmdT, keyWindow: settingsWindow, modalWindow: nil)
        )
        XCTAssertEqual(initialController.viewModel.tabs.count, 2)
    }

    private func commandKeyEvent(
        _ characters: String,
        flags: NSEvent.ModifierFlags = .command,
        window: NSWindow?
    ) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: flags,
                timestamp: 0,
                windowNumber: window?.windowNumber ?? 0,
                context: nil,
                characters: characters,
                charactersIgnoringModifiers: characters,
                isARepeat: false,
                keyCode: 17
            )
        )
    }

    func testShortcutMonitorConsumesEligibleNewTabEventAndIsInstalledOnce() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let appDelegate = makeIsolatedAppDelegate(store: store)
        appDelegate.restoreLaunchWindowsOrCreateDefault(
            visibleFrames: [NSRect(x: 0, y: 0, width: 1920, height: 1080)], showWindows: false
        )
        defer {
            appDelegate.removeShortcutFallbackMonitor()
            appDelegate.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }
        let controller = try XCTUnwrap(appDelegate.activeWindowControllers.first)

        XCTAssertFalse(appDelegate.hasShortcutEventMonitor)
        appDelegate.installShortcutFallbackMonitor()
        appDelegate.installShortcutFallbackMonitor()
        XCTAssertTrue(appDelegate.hasShortcutEventMonitor)

        // The monitor body consumes an eligible Command-T (returns nil) and adds one tab,
        // and passes unrelated events through untouched.
        // Exercise the closure that is actually registered with NSEvent, not just the
        // helper behind it: a closure that returned the event would double-fire ⌘T
        // once the File menu key equivalent works.
        let registered = appDelegate.shortcutMonitorHandler
        let cmdT = try commandKeyEvent("t", window: controller.window)
        XCTAssertNil(registered(cmdT))
        XCTAssertEqual(controller.viewModel.tabs.count, 2)
        let cmdR = try commandKeyEvent("r", window: controller.window)
        XCTAssertTrue(registered(cmdR) === cmdR)
        XCTAssertEqual(controller.viewModel.tabs.count, 2)

        appDelegate.removeShortcutFallbackMonitor()
        XCTAssertFalse(appDelegate.hasShortcutEventMonitor)
    }

    func testNewTabShortcutIgnoresCapsLockAndFunctionFlags() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let appDelegate = makeIsolatedAppDelegate(store: store)
        appDelegate.restoreLaunchWindowsOrCreateDefault(
            visibleFrames: [NSRect(x: 0, y: 0, width: 1920, height: 1080)], showWindows: false
        )
        defer {
            appDelegate.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }
        let controller = try XCTUnwrap(appDelegate.activeWindowControllers.first)

        let capsLockT = try commandKeyEvent("t", flags: [.command, .capsLock], window: controller.window)
        XCTAssertTrue(appDelegate.handleNewTabShortcutIfEligible(capsLockT, keyWindow: nil, modalWindow: nil))
        let functionT = try commandKeyEvent("t", flags: [.command, .function], window: controller.window)
        XCTAssertTrue(appDelegate.handleNewTabShortcutIfEligible(functionT, keyWindow: nil, modalWindow: nil))
        XCTAssertEqual(controller.viewModel.tabs.count, 3)

        // A real extra modifier still does not match.
        let optionT = try commandKeyEvent("t", flags: [.command, .option], window: controller.window)
        XCTAssertFalse(appDelegate.handleNewTabShortcutIfEligible(optionT, keyWindow: nil, modalWindow: nil))
        XCTAssertEqual(controller.viewModel.tabs.count, 3)
    }

    func testHiddenWindowDoesNotStealFocusFromVisibleWindow() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let appDelegate = makeIsolatedAppDelegate(store: store)
        appDelegate.restoreLaunchWindowsOrCreateDefault(
            visibleFrames: [NSRect(x: 0, y: 0, width: 1920, height: 1080)], showWindows: false
        )
        defer {
            appDelegate.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }
        let first = try XCTUnwrap(appDelegate.activeWindowControllers.first)
        XCTAssertTrue(appDelegate.focusedViewModel === first.viewModel)

        let hidden = try XCTUnwrap(
            appDelegate.openURLInNewWindow(try XCTUnwrap(URL(string: "https://example.com")), show: false)
        )
        XCTAssertFalse(hidden.viewModel === first.viewModel)
        XCTAssertFalse(appDelegate.focusedViewModel === hidden.viewModel)
    }

    func testNewTabShortcutOpensWindowFromAuxiliaryWindowWhenNoBrowserWindowExists() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let appDelegate = makeIsolatedAppDelegate(store: store)
        let settingsWindow = NSWindow(
            contentRect: NSRect(x: 300, y: 200, width: 480, height: 360),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        let event = try commandKeyEvent("t", window: settingsWindow)
        XCTAssertTrue(appDelegate.activeWindowControllers.isEmpty)
        XCTAssertTrue(
            appDelegate.handleNewTabShortcutIfEligible(event, keyWindow: settingsWindow, modalWindow: nil)
        )
        defer {
            appDelegate.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }
        XCTAssertEqual(appDelegate.activeWindowControllers.count, 1)
    }

    func testNewTabCommandOpensWindowWhenOnlyAuxiliaryWindowIsKey() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let appDelegate = makeIsolatedAppDelegate(store: store)
        let settingsWindow = NSWindow(
            contentRect: NSRect(x: 300, y: 200, width: 480, height: 360),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        let createdVM = try XCTUnwrap(
            appDelegate.handleNewTabCommand(showWindowIfCreated: false, keyWindow: settingsWindow)
        )
        defer {
            appDelegate.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }
        XCTAssertEqual(appDelegate.activeWindowControllers.count, 1)
        XCTAssertTrue(createdVM === appDelegate.activeWindowControllers[0].viewModel)
    }

    func testNewTabCommandOpensWindowWhenAllBrowserWindowsAreClosed() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let appDelegate = makeIsolatedAppDelegate(store: store)
        XCTAssertTrue(appDelegate.activeWindowControllers.isEmpty)
        XCTAssertNil(appDelegate.focusedViewModel)

        let createdVM = try XCTUnwrap(
            appDelegate.handleNewTabCommand(showWindowIfCreated: false, keyWindow: nil)
        )
        defer {
            appDelegate.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }

        XCTAssertEqual(appDelegate.activeWindowControllers.count, 1)
        XCTAssertTrue(appDelegate.focusedViewModel === createdVM)
        XCTAssertEqual(createdVM.tabs.count, 1)
        XCTAssertEqual(createdVM.tabs[0].systemTabType, .startPage)
        XCTAssertTrue(createdVM.shouldAutoFocusAddressBar)
    }

    func testPrimeMainMenuSubmenusNotifiesMenuDelegates() {
        final class RecordingMenuDelegate: NSObject, NSMenuDelegate {
            var updateCount = 0
            func menuNeedsUpdate(_ menu: NSMenu) {
                updateCount += 1
            }
        }

        let mainMenu = NSMenu(title: "Main")
        let fileItem = NSMenuItem(title: "File", action: nil, keyEquivalent: "")
        let fileSubmenu = NSMenu(title: "File")
        let delegate = RecordingMenuDelegate()
        fileSubmenu.delegate = delegate
        fileItem.submenu = fileSubmenu
        mainMenu.addItem(fileItem)

        let appDelegate = AppDelegate()
        appDelegate.primeMainMenuSubmenus(in: mainMenu)
        XCTAssertEqual(delegate.updateCount, 1)
    }

    func testOffScreenFrameIsClampedToAvailableScreen() throws {
        let visible = NSRect(x: 0, y: 0, width: 1440, height: 900)
        let offScreen = WindowFrameRect(x: 5000, y: 2000, width: 1600, height: 1000)

        let clamped = try XCTUnwrap(offScreen.clamped(to: [visible]))
        XCTAssertEqual(clamped.width, 1440)
        XCTAssertEqual(clamped.height, 900)
        XCTAssertTrue(visible.contains(clamped))
    }

    func testOpenURLInNewWindowOpensSeparateWindowAndPreservesOriginatingStartPage() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let appDelegate = makeIsolatedAppDelegate(store: store)
        XCTAssertNotNil(AppDelegate.shared)

        let startVM = BrowserViewModel(saveBrowserSession: { _, _ in })
        let originWindow = MainWindowController(
            viewModel: startVM,
            historyVM: HistoryViewModel(),
            bookmarkVM: BookmarkViewModel(),
            initialFrame: NSRect(x: 120, y: 140, width: 960, height: 720)
        )
        appDelegate.registerWindowController(originWindow)
        XCTAssertEqual(originWindow.viewModel.tabs.count, 1)
        XCTAssertEqual(originWindow.viewModel.tabs[0].systemTabType, .startPage)

        let targetURL = try XCTUnwrap(URL(string: "https://new-window-bookmark.example/path"))
        let createdWindow = try XCTUnwrap(appDelegate.openURLInNewWindow(targetURL, show: false))
        defer {
            appDelegate.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }

        XCTAssertEqual(appDelegate.activeWindowControllers.count, 2)
        XCTAssertFalse(createdWindow === originWindow)

        // Originating Start Page window must remain untouched on its single Start Page tab.
        XCTAssertEqual(originWindow.viewModel.tabs.count, 1)
        XCTAssertEqual(originWindow.viewModel.tabs[0].systemTabType, .startPage)
        XCTAssertNil(originWindow.viewModel.tabs[0].url)

        // Newly created window navigates its initial tab directly to the requested URL.
        XCTAssertEqual(createdWindow.viewModel.tabs.count, 1)
        XCTAssertEqual(createdWindow.viewModel.currentTab?.url, targetURL)
        XCTAssertFalse(createdWindow.viewModel.ownsSessionPersistence)
        XCTAssertNotEqual(createdWindow.window?.frame.origin, originWindow.window?.frame.origin)
    }

    func testCloseTabShortcutWorksImmediatelyOnFreshLaunchAndIgnoresAuxiliaryWindows() throws {
        let (store, dir) = try makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }

        let appDelegate = makeIsolatedAppDelegate(store: store)
        appDelegate.restoreLaunchWindowsOrCreateDefault(
            visibleFrames: [NSRect(x: 0, y: 0, width: 1920, height: 1080)], showWindows: false
        )
        defer {
            appDelegate.activeWindowControllers.forEach { $0.viewModel.invalidateRealmNavigationForWindowClose() }
        }
        let controller = try XCTUnwrap(appDelegate.activeWindowControllers.first)
        _ = controller.viewModel.addNewTab()
        XCTAssertEqual(controller.viewModel.tabs.count, 2)

        // Fresh launch: ⌘W delivered to the browser window is consumed and closes the active tab.
        let registered = appDelegate.shortcutMonitorHandler
        let cmdW = try commandKeyEvent("w", window: controller.window)
        XCTAssertNil(registered(cmdW))
        XCTAssertEqual(controller.viewModel.tabs.count, 1)

        // Extra modifiers do not match.
        let optionW = try commandKeyEvent("w", flags: [.command, .option], window: controller.window)
        XCTAssertTrue(registered(optionW) === optionW)
        XCTAssertEqual(controller.viewModel.tabs.count, 1)

        // Auxiliary windows (e.g. Settings) must pass ⌘W through to AppKit.
        let settingsPanel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 300),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        let auxW = try commandKeyEvent("w", window: settingsPanel)
        XCTAssertTrue(registered(auxW) === auxW)
        XCTAssertEqual(controller.viewModel.tabs.count, 1)

        // Modal dialogs block the browser-window shortcut fallback.
        XCTAssertFalse(appDelegate.handleCloseTabShortcutIfEligible(cmdW, modalWindow: settingsPanel))
        XCTAssertEqual(controller.viewModel.tabs.count, 1)
    }
}
