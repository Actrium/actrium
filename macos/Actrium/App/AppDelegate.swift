import AppKit
import SwiftUI
import Combine
import ActriumIPC

/// Application delegate - manages AppKit windows
final class AppDelegate: NSObject, NSApplicationDelegate, ObservableObject {

    private static weak var launchedInstance: AppDelegate?
    private static weak var latestInstance: AppDelegate?

    /// Active AppDelegate instance. SwiftUI's `@NSApplicationDelegateAdaptor`
    /// installs an internal wrapper on `NSApplication.shared.delegate`, so
    /// `NSApp.delegate as? AppDelegate` evaluates to `nil` at runtime.
    static var shared: AppDelegate? {
        (NSApplication.shared.delegate as? AppDelegate) ?? launchedInstance ?? latestInstance
    }

    override init() {
        super.init()
        Self.latestInstance = self
    }

    // MARK: - Properties

    /// Shared view models (global across all windows)
    let historyVM = HistoryViewModel()
    let bookmarkVM = BookmarkViewModel()

    /// Active window controllers
    private var windowControllers: [MainWindowController] = []
    var activeWindowControllers: [MainWindowController] { windowControllers }

    /// Multi-window session store (persists all open windows + frames across ⌘Q).
    var windowSessionStore: MacOSWindowSessionStore = .shared
    /// Factory for browser view models (injectable in tests to isolate persistence side effects).
    var makeBrowserViewModel: () -> BrowserViewModel = { BrowserViewModel() }
    private var isTerminating = false
    private var isRestoringLaunchWindows = false

    /// Currently focused browser view model (nil when a non-browser window such as Settings is key).
    @Published var focusedViewModel: BrowserViewModel? {
        didSet {
            if let focusedViewModel {
                lastFocusedBrowserViewModel = focusedViewModel
            }
        }
    }

    /// Most recently focused browser view model while its window remains open,
    /// preserved when auxiliary windows (e.g. Settings) become key so quit
    /// snapshots restore focus to the last active browser window.
    private(set) weak var lastFocusedBrowserViewModel: BrowserViewModel?

    private let zoomMenu = ZoomMenu()
    private var cancellables = Set<AnyCancellable>()
    private var shortcutEventMonitor: Any?
    private var pendingCapabilityPrompts: [UUID: Set<String>] = [:]

    /// Restart restore (15-B B7) is a one-shot launch restore: only the first
    /// window created after launch rebuilds the persisted session. Windows
    /// opened later (File > New Window, dock reopen) must start fresh —
    /// restoring again would clone the live session into a second window,
    /// including tab UUIDs, which shared per-tab surfaces cannot span.
    private var didRestoreLaunchSession = false

    // MARK: - NSApplicationDelegate

    func applicationDidFinishLaunching(_ notification: Notification) {
        Self.launchedInstance = self
        AppearanceManager.shared.apply()
        // Disable window state restoration
        UserDefaults.standard.set(false, forKey: "NSQuitAlwaysKeepsWindows")

        // Suppress common system warnings in development
        UserDefaults.standard.set(false, forKey: "NSConstraintBasedLayoutLogUnsatisfiable")

        // Initialize services
        initializeServices()

        // Setup notification listeners before creating windows
        setupNotifications()
        zoomMenu.install(delegate: self)

        // Restore multi-window session (or create initial window)
        restoreLaunchWindowsOrCreateDefault()
        primeMainMenuSubmenus()

        // Ensure focusedViewModel and SwiftUI menu delegates settle on the next run-loop tick
        DispatchQueue.main.async { [weak self] in
            self?.refreshFocusedViewModel()
            self?.primeMainMenuSubmenus()
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        return false  // Keep app running even when all windows are closed
    }

    func applicationDidBecomeActive(_ notification: Notification) {
        refreshFocusedViewModel()
        primeMainMenuSubmenus()
        RealmServiceBindings.shared.refreshAssurance()
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        persistWindowSession()
        isTerminating = true
        return .terminateNow
    }

    func applicationWillTerminate(_ notification: Notification) {
        if !isTerminating {
            persistWindowSession()
            isTerminating = true
        }
        removeShortcutFallbackMonitor()
        RendererProcessPool.shared.shutdown()
        VaultManager.shared.lock()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            createNewWindow()
        }
        return true
    }

    // MARK: - Initialization

    private func initializeServices() {
        RealmServiceBindings.shared.openTabs = { [weak self] in
            self?.windowControllers.flatMap { $0.viewModel.tabs } ?? []
        }

        // Setup crash handler
        CrashHandler.setup()

        // Initialize XPC notification bridge
        _ = XPCNotificationBridge.shared

        // Initialize TabProcessManager
        _ = TabProcessManager.shared

        // Prewarm the browser-style homogeneous Renderer pool.
        RendererProcessPool.shared.isTabFocused = { [weak self] tabId in
            self?.windowControllers.contains { $0.viewModel.actriumMode == .focus(tabId: tabId) } == true
        }
        RendererProcessPool.shared.reloadableBackgroundTabLastUse = { [weak self] tabId in
            guard let self, self.pendingCapabilityPrompts[tabId] == nil else { return nil }
            return BrowserViewModel.backgroundLastUse(of: tabId, in: self.windowControllers.map(\.viewModel))
        }
        RendererProcessPool.shared.documentWindow = { [weak self] tabId, reloadKey in
            self?.documentController(tabId: tabId, reloadKey: reloadKey)?.window
        }
        configureGuestFileWindows()
        Task { @MainActor in
            _ = RendererProcessPool.shared.verifyRendererHelper()
            await RendererProcessPool.shared.prewarmInitialRenderersAsync()
        }

        // Initialize vault manager
        _ = VaultManager.shared

        // Pre-compile ad-blocking rules so they're ready when tabs open
        ContentBlockerManager.shared.loadRules { _ in }

        // Restore the local-folder browser sync provider selection
        SyncManager.shared.restoreOnLaunch()

        Task.detached(priority: .utility) {
            ActrPackageDownloadService.cleanupOrphanedTemporaryDownloads()
        }
    }

    private func configureGuestFileWindows() {
        RendererProcessPool.shared.fileImportWindow = { [weak self] tabId, reloadKey in
            self?.guestFileWindow(
                tabId: tabId, reloadKey: reloadKey, capability: GuestFileImportCall.capability,
                isDeclared: RendererFileImport.isDeclared
            )
        }
        RendererProcessPool.shared.canWriteReference = { [weak self] tabId, reloadKey in
            guard let self, let tab = self.documentController(tabId: tabId, reloadKey: reloadKey)?.viewModel.currentTab,
                  tab.permissions.contains(RendererLocalStorage.referenceWrite) || tab.permissions.contains("host:file-reference"),
                  self.guestFileWindow(tabId: tabId, reloadKey: reloadKey, capability: GuestFileImportCall.capability,
                                       isDeclared: RendererFileImport.isDeclared) != nil else { return false }
            return CapabilityPermissionStore.shared.hasGrant(
                tabId: tabId, appId: tab.appId, capability: RendererLocalStorage.referenceWrite
            )
        }
        RendererProcessPool.shared.filePreviewWindow = { [weak self] tabId, reloadKey in
            guard let controller = self?.documentController(tabId: tabId, reloadKey: reloadKey),
                  controller.viewModel.currentTabId == tabId,
                  controller.viewModel.actriumMode == .focus(tabId: tabId),
                  let tab = controller.viewModel.currentTab, let window = controller.window else {
                throw RendererFileImport.PreviewFailure.inactive
            }
            guard RendererFileImport.declaresPreview(manifest: tab.capabilityManifestJSON, permissions: tab.permissions) else {
                throw RendererFileImport.PreviewFailure.undeclared
            }
            // Preview is declaration-only. Revoking the picker grant also revokes external access to its references.
            guard CapabilityPermissionStore.shared.hasGrant(
                tabId: tabId, appId: tab.appId, capability: GuestFileImportCall.capability
            ) else { throw RendererFileImport.PreviewFailure.revoked }
            return window
        }
        RendererProcessPool.shared.fileExportWindow = { [weak self] tabId, reloadKey in
            self?.guestFileWindow(
                tabId: tabId, reloadKey: reloadKey, capability: GuestFileExportCall.capability,
                isDeclared: RendererFileExport.isDeclared
            )
        }
    }

    private func documentController(tabId: UUID, reloadKey: Int) -> MainWindowController? {
        windowControllers.first { controller in
            controller.viewModel.tabs.contains { $0.id == tabId && $0.reloadNonce == reloadKey }
        }
    }

    private func guestFileWindow(
        tabId: UUID, reloadKey: Int, capability: String, isDeclared: @MainActor (String?, [String]) -> Bool
    ) -> NSWindow? {
        guard let controller = documentController(tabId: tabId, reloadKey: reloadKey),
              controller.viewModel.currentTabId == tabId,
              controller.viewModel.actriumMode == .focus(tabId: tabId),
              let tab = controller.viewModel.currentTab,
              isDeclared(tab.capabilityManifestJSON, tab.permissions),
              CapabilityPermissionStore.shared.hasGrant(
                tabId: tabId, appId: tab.appId, capability: capability
              ) else { return nil }
        return controller.window
    }

    private func setupNotifications() {
        // Listen for new window requests
        NotificationCenter.default.publisher(for: .openNewWindowWithGroup)
            .receive(on: RunLoop.main)
            .sink { [weak self] notification in
                guard let transfer = notification.object as? TabGroupWindowTransfer else { return }
                self?.createWindow(groupTransfer: transfer)
            }
            .store(in: &cancellables)

        installWindowFocusObservers()
        installShortcutFallbackMonitor()

        NotificationCenter.default.publisher(
            for: XPCNotificationBridge.capabilityPermissionRequest
        )
        .sink { [weak self] notification in
            self?.handleCapabilityPermissionRequest(notification)
        }
        .store(in: &cancellables)
    }

    private func handleCapabilityPermissionRequest(_ notification: Notification) {
        guard let userInfo = notification.userInfo,
              let tabIdString = userInfo["tabId"] as? String,
              let tabId = UUID(uuidString: tabIdString),
              let capability = userInfo["capability"] as? String else {
            return
        }

        guard let controller = windowControllers.first(where: {
            $0.viewModel.tabs.contains(where: { $0.id == tabId })
        }), let tab = controller.viewModel.tabs.first(where: { $0.id == tabId }) else {
            return
        }
        let declared = tab.permissions.contains {
            capability == $0 || capability.hasPrefix($0 + ".")
        }
        guard declared else {
            NSLog("Capability permission request rejected as undeclared: %@", capability)
            return
        }

        guard pendingCapabilityPrompts[tabId]?.contains(capability) != true,
              let window = controller.window else {
            return
        }
        pendingCapabilityPrompts[tabId, default: []].insert(capability)

        let alert = NSAlert()
        alert.alertStyle = .informational
        // The requester must be the shell's verified application identity, not
        // the tab title: a guest can retitle its tab at runtime and must not
        // be able to spoof the name in a permission prompt.
        let defaultRequester = NSLocalizedString(
            "permission.capability.defaultRequester",
            value: "this application",
            comment: "Fallback requester name in capability permission prompt"
        )
        let requester = tab.verifiedAppName ?? defaultRequester
        let titleFormat = NSLocalizedString(
            "permission.capability.title",
            value: "Allow \"%@\" to use %@?",
            comment: "Title for capability permission prompt"
        )
        alert.messageText = String(format: titleFormat, requester, capability)
        alert.informativeText = NSLocalizedString(
            "permission.capability.message",
            value: "You can allow this for the current session or always.",
            comment: "Message for capability permission prompt"
        )
        if capability == RendererLocalStorage.referenceWrite {
            alert.informativeText = NSLocalizedString(
                "permission.referenceWrite.message",
                value: "This application can change the original files you select. These changes are saved outside Actrium.",
                comment: "Warning before granting access to edit original files"
            )
        }
        alert.addButton(withTitle: NSLocalizedString(
            "permission.button.allowSession",
            value: "Allow This Session",
            comment: "Allow capability for current session"
        ))
        alert.addButton(withTitle: NSLocalizedString(
            "permission.button.alwaysAllow",
            value: "Always Allow",
            comment: "Always allow capability"
        ))
        alert.addButton(withTitle: NSLocalizedString(
            "permission.button.dontAllow",
            value: "Don't Allow",
            comment: "Deny capability permission"
        ))

        alert.beginSheetModal(for: window) { [weak self, weak controller] response in
            guard let self else { return }
            self.pendingCapabilityPrompts[tabId]?.remove(capability)
            if self.pendingCapabilityPrompts[tabId]?.isEmpty == true {
                self.pendingCapabilityPrompts.removeValue(forKey: tabId)
            }
            let choice: CapabilityPermissionChoice
            switch response {
            case .alertFirstButtonReturn:
                choice = .allowForSession
            case .alertSecondButtonReturn:
                choice = .alwaysAllow
            case .alertThirdButtonReturn:
                choice = .deny
            default:
                // A cancelled sheet is not a user denial.
                return
            }
            controller?.viewModel.resolveCapabilityPermission(
                tabId: tabId,
                capability: capability,
                choice: choice
            )
        }
    }

    func installWindowFocusObservers() {
        // Track key window changes so SwiftUI menus re-evaluate
        NotificationCenter.default.publisher(for: NSWindow.didBecomeKeyNotification)
            .receive(on: RunLoop.main)
            .sink { [weak self] notification in
                self?.refreshFocusedViewModel(keyWindow: notification.object as? NSWindow)
            }
            .store(in: &cancellables)

        NotificationCenter.default.publisher(for: NSWindow.didResignKeyNotification)
            .receive(on: RunLoop.main)
            .sink { [weak self] _ in
                self?.refreshFocusedViewModel()
            }
            .store(in: &cancellables)
    }

    func refreshFocusedViewModel(keyWindow: NSWindow? = nil) {
        if let keyWindow {
            focusedViewModel = windowControllers.first { $0.window === keyWindow }?.viewModel
            return
        }
        if let keyController = windowControllers.first(where: { $0.window?.isKeyWindow == true }) {
            focusedViewModel = keyController.viewModel
            return
        }
        if let actualKeyWindow = NSApp.keyWindow {
            focusedViewModel = windowControllers.first { $0.window === actualKeyWindow }?.viewModel
            return
        }
        if let mainController = windowControllers.first(where: { $0.window?.isMainWindow == true }) {
            focusedViewModel = mainController.viewModel
            return
        }
        if let lastFocused = lastFocusedBrowserViewModel,
           windowControllers.contains(where: { $0.viewModel === lastFocused && $0.window?.isVisible == true }) {
            focusedViewModel = lastFocused
            return
        }
        focusedViewModel = windowControllers.last(where: { $0.window?.isVisible == true })?.viewModel
    }

    /// Force SwiftUI's lazy menu delegates to populate and validate top-level
    /// submenus on launch, since Actrium suppresses its placeholder WindowGroup
    /// and manages browser windows directly through AppKit.
    func primeMainMenuSubmenus(in mainMenu: NSMenu? = NSApp.mainMenu) {
        guard let mainMenu else { return }
        for topItem in mainMenu.items {
            guard let submenu = topItem.submenu else { continue }
            submenu.delegate?.menuNeedsUpdate?(submenu)
            submenu.update()
        }
    }

    func installShortcutFallbackMonitor() {
        guard shortcutEventMonitor == nil else { return }
        shortcutEventMonitor = NSEvent.addLocalMonitorForEvents(
            matching: .keyDown,
            handler: shortcutMonitorHandler
        )
    }

    /// The exact closure registered with the local monitor. `nil` consumes the
    /// event; returning the event lets normal routing (and the menu) continue.
    /// A deallocated delegate must not swallow keystrokes.
    var shortcutMonitorHandler: (NSEvent) -> NSEvent? {
        { [weak self] event in
            guard let self else { return event }
            return self.handleShortcutEvent(event)
        }
    }

    /// Whether the local key-down fallback monitor is installed.
    var hasShortcutEventMonitor: Bool { shortcutEventMonitor != nil }

    /// Removes the fallback monitor (also used when the app terminates).
    func removeShortcutFallbackMonitor() {
        if let shortcutEventMonitor {
            NSEvent.removeMonitor(shortcutEventMonitor)
            self.shortcutEventMonitor = nil
        }
    }

    /// Body of the local monitor: returns `nil` to consume the event, or the
    /// event itself to let normal routing continue.
    func handleShortcutEvent(_ event: NSEvent) -> NSEvent? {
        if handleNewTabShortcutIfEligible(event) || handleCloseTabShortcutIfEligible(event) {
            return nil
        }
        return event
    }

    /// Handles Command-W for browser windows when macOS delivers the keystroke
    /// to `NSApp.sendEvent` before SwiftUI's suppressed-scene menu bar has been
    /// opened for the first time. Auxiliary windows, sheets, and modal panels
    /// are left untouched so AppKit enforces their standard dismissal rules.
    func handleCloseTabShortcutIfEligible(
        _ event: NSEvent,
        modalWindow: NSWindow? = NSApp.modalWindow
    ) -> Bool {
        let modifiers = event.modifierFlags
            .intersection(.deviceIndependentFlagsMask)
            .subtracting([.capsLock, .function, .numericPad])
        guard modifiers == .command,
              event.charactersIgnoringModifiers?.lowercased() == "w",
              modalWindow == nil,
              let eventWindow = event.window,
              let controller = windowControllers.first(where: { $0.window === eventWindow }),
              eventWindow.attachedSheet == nil else {
            return false
        }
        focusedViewModel = controller.viewModel
        controller.viewModel.closeCurrentTab()
        return true
    }

    /// Handles Command-T when macOS delivers the keystroke to `NSApp.sendEvent`
    /// before SwiftUI's suppressed-scene menu bar has been opened for the first time.
    func handleNewTabShortcutIfEligible(
        _ event: NSEvent,
        keyWindow: NSWindow? = NSApp.keyWindow,
        modalWindow: NSWindow? = NSApp.modalWindow
    ) -> Bool {
        // Caps Lock, fn and numeric-pad flags are incidental to the shortcut.
        let modifiers = event.modifierFlags
            .intersection(.deviceIndependentFlagsMask)
            .subtracting([.capsLock, .function, .numericPad])
        guard modifiers == .command,
              event.charactersIgnoringModifiers?.lowercased() == "t",
              modalWindow == nil else {
            return false
        }

        if let eventWindow = event.window {
            guard let controller = windowControllers.first(where: { $0.window === eventWindow }) else {
                // An auxiliary window (Settings, DevTools) is key. With no browser
                // window left, ⌘T still opens one instead of waiting for the menu.
                guard windowControllers.isEmpty, eventWindow.attachedSheet == nil else { return false }
                return handleNewTabCommand(keyWindow: eventWindow) != nil
            }
            guard controller.window?.attachedSheet == nil else { return false }
            focusedViewModel = controller.viewModel
            _ = controller.viewModel.addNewTab()
            return true
        }

        if windowControllers.isEmpty {
            return handleNewTabCommand(keyWindow: keyWindow) != nil
        }

        return false
    }

    /// Executes the New Tab command (Command-T or File > New Tab), falling back
    /// to a visible browser window during launch activation or opening a new
    /// browser window when all browser windows have been closed.
    @discardableResult
    func handleNewTabCommand(
        showWindowIfCreated: Bool = true,
        keyWindow: NSWindow? = NSApp.keyWindow
    ) -> BrowserViewModel? {
        if let vm = focusedViewModel {
            _ = vm.addNewTab()
            return vm
        }
        if keyWindow == nil,
           let fallback = (lastFocusedBrowserViewModel.flatMap { last in
               windowControllers.first { $0.viewModel === last }?.viewModel
           }) ?? windowControllers.last?.viewModel {
            focusedViewModel = fallback
            _ = fallback.addNewTab()
            return fallback
        }
        // No browser window exists (a Settings or DevTools window may still be key).
        if windowControllers.isEmpty {
            let controller = createWindow(show: showWindowIfCreated, suppressLaunchRestore: true)
            // The command explicitly asked for this window, shown or not.
            if let controller { focusedViewModel = controller.viewModel }
            controller?.viewModel.requestAddressBarFocus()
            return controller?.viewModel
        }
        return nil
    }

    // MARK: - Window Management

    @MainActor
    func protectedPackageDigests() -> Set<String> {
        var digests = Set<String>()
        for controller in windowControllers {
            for tab in controller.viewModel.tabs {
                guard let path = tab.guestExtractedPath,
                      let digest = ActrPackageCache.digest(fromExtractedPath: path)
                else { continue }
                digests.insert(digest)
            }
        }
        return digests
    }

    @objc func createNewWindow() {
        _ = createWindow()
    }

    /// Create a new browser window and navigate its initial tab directly to `url`,
    /// leaving the originating window and its tabs untouched.
    @discardableResult
    func openURLInNewWindow(_ url: URL, show: Bool = true) -> MainWindowController? {
        guard let controller = createWindow(show: show, suppressLaunchRestore: true) else {
            return nil
        }
        if url.isFileURL,
           url.pathExtension.lowercased() == "actr",
           let currentTabId = controller.viewModel.currentTabId,
           controller.viewModel.currentTab?.isShowingStartPage == true {
            _ = controller.viewModel.importACTRPackage(
                from: url.standardizedFileURL,
                replacingTabId: currentTabId
            )
        } else {
            controller.viewModel.navigateCurrentTab(to: url.absoluteString)
        }
        return controller
    }

    /// Restore all windows that were open when the app last quit via ⌘Q.
    /// Falls back to the legacy single-window BrowserDataRepository snapshot
    /// when no multi-window snapshot file exists yet (upgrade path).
    func restoreLaunchWindowsOrCreateDefault(
        visibleFrames: [NSRect] = NSScreen.screens.map(\.visibleFrame),
        showWindows: Bool = true
    ) {
        guard !didRestoreLaunchSession else {
            createNewWindow()
            return
        }

        guard let snapshot = windowSessionStore.load() else {
            // No multi-window snapshot yet — fall back to legacy single-window restore.
            claimFocusIfHidden(createWindow(show: showWindows), showWindows: showWindows)
            return
        }

        didRestoreLaunchSession = true

        // User manually closed all windows before quitting: open one fresh window.
        guard !snapshot.windows.isEmpty else {
            claimFocusIfHidden(createWindow(show: showWindows), showWindows: showWindows)
            return
        }

        isRestoringLaunchWindows = true
        defer { isRestoringLaunchWindows = false }

        var restoredControllers: [MainWindowController] = []
        for (index, entry) in snapshot.windows.enumerated() {
            let viewModel = makeBrowserViewModel()
            viewModel.historyVM = historyVM

            let frame = entry.frame?.clamped(to: visibleFrames)
            let windowController = MainWindowController(
                viewModel: viewModel,
                historyVM: historyVM,
                bookmarkVM: bookmarkVM,
                initialFrame: frame
            )

            assignSessionOwnership(to: viewModel, isLaunchRestoreWindow: index == 0)
            registerWindowController(windowController)
            viewModel.restoreSessionIfNeeded { entry.restoredSession }
            restoredControllers.append(windowController)
        }

        let activeIndex = max(0, min(snapshot.activeWindowIndex, restoredControllers.count - 1))
        if showWindows {
            for (index, controller) in restoredControllers.enumerated() where index != activeIndex {
                controller.showWindow(makeKey: false)
            }
            restoredControllers[activeIndex].showWindow(makeKey: true)
        }

        focusedViewModel = restoredControllers[activeIndex].viewModel
        DevToolsManager.shared.activeBrowserViewModel = restoredControllers[activeIndex].viewModel
        if showWindows {
            refreshFocusedViewModel()
        }
    }

    /// The launch-restore path may deliberately create windows without showing
    /// them (tests, headless launch). It owns focus explicitly in that case.
    private func claimFocusIfHidden(_ controller: MainWindowController?, showWindows: Bool) {
        guard !showWindows, let controller else { return }
        focusedViewModel = controller.viewModel
        DevToolsManager.shared.activeBrowserViewModel = controller.viewModel
    }

    @discardableResult
    private func createWindow(
        groupTransfer: TabGroupWindowTransfer? = nil,
        initialFrame: NSRect? = nil,
        show: Bool = true,
        suppressLaunchRestore: Bool = false
    ) -> MainWindowController? {
        let anchorWindow = initialFrame == nil
            ? (windowControllers.first { $0.window?.isKeyWindow == true } ?? windowControllers.last)?.window
            : nil

        let viewModel = makeBrowserViewModel()
        viewModel.historyVM = historyVM

        let windowController = MainWindowController(
            viewModel: viewModel,
            historyVM: historyVM,
            bookmarkVM: bookmarkVM,
            initialFrame: initialFrame
        )
        if let anchorWindow, !anchorWindow.styleMask.contains(.fullScreen) {
            let anchorTopLeft = NSPoint(x: anchorWindow.frame.minX, y: anchorWindow.frame.maxY)
            _ = windowController.window?.cascadeTopLeft(from: anchorTopLeft)
        }

        // Ownership must be settled before a group transfer inserts tabs:
        // insertTabFromCrossWindow persists the destination's session, and
        // a non-owner destination must not overwrite the owner's snapshot.
        let isLaunchRestoreWindow = !suppressLaunchRestore && groupTransfer == nil && !didRestoreLaunchSession
        assignSessionOwnership(to: viewModel, isLaunchRestoreWindow: isLaunchRestoreWindow)

        if let groupTransfer, !groupTransfer.move(to: viewModel) { return nil }

        registerWindowController(windowController)
        if show {
            windowController.showWindow()
        }
        // A window created without being shown can never be key, so it must not
        // become the target of focus-driven commands (New Tab, Close Tab, ...).
        if show {
            focusedViewModel = viewModel
        }
        refreshFocusedViewModel()

        // Restart restore (15-B B7): rebuild the persisted session into the
        // first window; actr:// instance addresses rebind with the same ActrId.
        if isLaunchRestoreWindow {
            didRestoreLaunchSession = true
            viewModel.restoreSessionIfNeeded()
        }

        persistWindowSession()

        // Register with DevTools
        DevToolsManager.shared.activeBrowserViewModel = viewModel
        return windowController
    }

    /// Decide restart-snapshot ownership for a window about to be created.
    /// The launch-restore window owns it (the BrowserViewModel default).
    /// Otherwise ownership stays with the current live owner; when no live
    /// window owns it (e.g. Dock reopen after all windows were closed) the
    /// new window keeps it so its browsing persists again.
    func assignSessionOwnership(to viewModel: BrowserViewModel, isLaunchRestoreWindow: Bool) {
        guard !isLaunchRestoreWindow else { return }
        if windowControllers.contains(where: { $0.viewModel.ownsSessionPersistence }) {
            // A live window already owns the shared restart snapshot; this
            // window must not overwrite it with its own tabs.
            viewModel.ownsSessionPersistence = false
        }
    }

    /// Track a window and wire its close callback so closing the window
    /// releases the controller and hands off session ownership.
    func registerWindowController(_ controller: MainWindowController) {
        windowControllers.append(controller)
        controller.onWindowClosed = { [weak self] closed in
            self?.removeWindowController(closed)
        }
        controller.onWindowFrameChanged = { [weak self] in
            self?.persistWindowSession()
        }
        controller.viewModel.onWindowSessionMutated = { [weak self] in
            self?.persistWindowSession()
        }
    }

    func removeWindowController(_ controller: MainWindowController) {
        let wasSessionOwner = controller.viewModel.ownsSessionPersistence
        windowControllers.removeAll { $0 === controller }
        ViewBridgeCoordinatorManager.shared.unbind(from: controller.viewModel)
        // Revoke the closed window's write access before the handoff: an
        // in-flight task (e.g. restoreInstanceTab awaiting serviceRecover)
        // may retain its view model and persist after this point.
        controller.viewModel.ownsSessionPersistence = false
        controller.viewModel.onWindowSessionMutated = nil
        controller.onWindowFrameChanged = nil
        if wasSessionOwner, let heir = windowControllers.first {
            // Keep the restart snapshot owned by a live window.
            heir.viewModel.adoptSessionPersistence()
        }
        if lastFocusedBrowserViewModel === controller.viewModel {
            lastFocusedBrowserViewModel = nil
        }
        refreshFocusedViewModel()
        if !isTerminating {
            persistWindowSession()
        }
    }

    func persistWindowSession() {
        guard !isRestoringLaunchWindows, !isTerminating else { return }
        let entries = windowControllers.map { controller in
            MacOSWindowSessionStore.entry(
                tabs: controller.viewModel.tabs,
                currentTabId: controller.viewModel.currentTabId,
                frame: controller.persistableWindowFrame
            )
        }
        let activeIndex = windowControllers.firstIndex { $0.window?.isKeyWindow == true }
            ?? windowControllers.firstIndex { $0.viewModel === focusedViewModel }
            ?? windowControllers.firstIndex { $0.viewModel === lastFocusedBrowserViewModel }
            ?? 0
        windowSessionStore.save(
            MacOSWindowSessionSnapshot(windows: entries, activeWindowIndex: activeIndex)
        )
    }

    func toggleNativeFullScreenForKeyWindow() {
        if let controller = windowControllers.first(where: { $0.window?.isKeyWindow == true }) {
            controller.toggleNativeFullScreen()
            return
        }

        if let keyWindow = NSApp.keyWindow,
           let controller = windowControllers.first(where: { $0.window === keyWindow }) {
            controller.toggleNativeFullScreen()
            return
        }

        NSApp.keyWindow?.toggleFullScreen(nil)
    }
}
