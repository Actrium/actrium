import ActriumCore
import AppKit
import Testing
@testable import Actrium

private final class InputTestWindow: NSWindow {
    override var isKeyWindow: Bool { true }
}

struct RendererSurfaceKeyboardFocusTests {
    @Test @MainActor func backgroundSurfaceReleasesAndCannotReclaimIMEFocus() throws {
        let window = InputTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 300),
            styleMask: .titled, backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let surface = RendererSurfaceHostView(frame: window.contentLayoutRect)
        window.contentView?.addSubview(surface)
        surface.activateIMEComposition()
        let ime = try #require(window.firstResponder as? IMECompositionView)
        surface.allowsInput = false
        #expect(window.firstResponder !== ime)
        surface.activateIMEComposition()
        #expect(window.firstResponder !== ime)

        surface.allowsInput = true
        surface.activateIMEComposition()
        #expect(window.firstResponder === ime)
    }

    @Test @MainActor func losingFocusBeforeTheSurfaceTaskRunsKeepsTheTabDormant() async throws {
        let window = BrowserViewModel(saveBrowserSession: { _, _ in })
        let first = window.addNewTab(focusAddressBar: false)
        let second = window.addNewTab(focusAddressBar: false)
        let storage = GuestStorageDatabase(database: GuestLocalStorage(path: ":memory:"))
        let pool = RendererProcessPool(localStorage: RendererLocalStorage(access: storage))
        pool.isTabFocused = { window.actriumMode == .focus(tabId: $0) }
        pool.unloadedTabs.insert(first.id)
        let surface = RendererSurfaceHostView(frame: .zero, rendererPool: pool)
        defer {
            surface.prepareForReuse()
            pool.shutdown()
        }

        window.switchToTab(id: first.id)
        #expect(pool.isTabFocused(first.id))
        surface.tabId = first.id
        surface.fingerprint = "dormant-test"
        surface.isFocusedTab = true
        surface.apply(config: ["reloadKey": 0])
        #expect(surface.accessibilityChildren()?.first is NSProgressIndicator)
        window.switchToTab(id: second.id)
        #expect(!pool.isTabFocused(first.id))
        // The representable still has stale focus until SwiftUI delivers its next update.
        let deadline = ContinuousClock.now + .seconds(2)
        while surface.accessibilityChildren()?.first is NSProgressIndicator, .now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(surface.accessibilityChildren()?.isEmpty == true)
        #expect(pool.isTabUnloaded(first.id))
        #expect(pool.rendererIdentifier(for: first.id) == nil)
    }

    @Test @MainActor func focusedFrontShowsProgressUntilFailureOrUnload() {
        let surface = RendererSurfaceHostView(frame: NSRect(x: 0, y: 0, width: 320, height: 200))
        let tab = UUID()
        surface.tabId = tab
        surface.fingerprint = "ordinary"
        surface.isFocusedTab = true
        surface.apply(config: ["reloadKey": 0])
        #expect(surface.accessibilityChildren()?.first is NSProgressIndicator)
        NotificationCenter.default.post(name: .rendererProcessUnloaded, object: nil, userInfo: ["tabId": tab])
        #expect(surface.accessibilityChildren()?.isEmpty == true)
        surface.prepareForReuse()
    }

    @Test @MainActor func unloadingClearsStaleRendererFailureWithoutRestartingIt() {
        let surface = RendererSurfaceHostView(frame: .zero)
        let tab = UUID()
        surface.tabId = tab
        let center = NotificationCenter.default
        center.post(name: .rendererProcessCrashed, object: nil, userInfo: ["tabId": tab])
        center.post(name: .rendererProcessUnloaded, object: nil, userInfo: ["tabId": UUID()])
        #expect(surface.accessibilityChildren()?.first is NSTextField)
        center.post(name: .rendererProcessUnloaded, object: nil, userInfo: ["tabId": tab])
        #expect(surface.accessibilityChildren()?.isEmpty == true)
    }

    @Test @MainActor func rendererCrashWithoutARecoverableConfigurationShowsNativeError() {
        let surface = RendererSurfaceHostView(frame: NSRect(x: 0, y: 0, width: 400, height: 220))
        let tab = UUID()
        surface.tabId = tab

        NotificationCenter.default.post(name: .rendererProcessCrashed, object: nil, userInfo: ["tabId": UUID()])
        #expect(surface.accessibilityChildren()?.isEmpty == true)
        NotificationCenter.default.post(name: .rendererProcessCrashed, object: nil, userInfo: ["tabId": tab])

        let label = surface.accessibilityChildren()?.first as? NSTextField
        #expect(label?.stringValue.hasPrefix(RendererSurfaceHostView.failureMessage + " TAB_") == true)
    }

    @Test @MainActor func copyRequiresSelectionInTheFocusedSurface() {
        let window = NSWindow(contentRect: .zero, styleMask: .titled, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let surface = RendererSurfaceHostView(frame: .zero)
        let address = NSTextField()
        window.contentView?.addSubview(surface)
        window.contentView?.addSubview(address)
        let tab = UUID()
        surface.tabId = tab
        #expect(window.makeFirstResponder(surface))
        let copy = NSMenuItem(title: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        func select(_ id: UUID) {
            NotificationCenter.default.post(name: .rendererDocumentSelection, object: nil,
                                             userInfo: ["tabId": id, "active": true])
        }
        select(UUID())
        #expect(!surface.validateMenuItem(copy))
        select(tab)
        #expect(surface.validateMenuItem(copy))
        #expect(window.makeFirstResponder(address))
        #expect(!surface.validateMenuItem(copy))
    }

    @Test @MainActor func selectionObserversDoNotRetainInteraction() {
        let window = NSWindow(contentRect: .zero, styleMask: .titled, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let surface = RendererSurfaceHostView(frame: .zero)
        window.contentView?.addSubview(surface)
        let tab = UUID()
        surface.tabId = tab
        var interaction: RendererDocumentInteraction? = RendererDocumentInteraction(surface: surface)
        weak let releasedInteraction = interaction
        NotificationCenter.default.post(name: .rendererDocumentSelection, object: nil,
                                        userInfo: ["tabId": tab, "active": true])
        #expect(interaction?.hasSelection == true)

        interaction = nil
        #expect(releasedInteraction == nil)
    }

    @Test @MainActor func rendererTextInputFocusClearsOnlyItsOwnDocumentSelection() {
        let window = NSWindow(contentRect: .zero, styleMask: .titled, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let surface = RendererSurfaceHostView(frame: .zero)
        window.contentView?.addSubview(surface)
        let tab = UUID()
        surface.tabId = tab
        #expect(window.makeFirstResponder(surface))
        let copy = NSMenuItem(title: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        let notifications = NotificationCenter.default
        notifications.post(name: .rendererDocumentSelection, object: nil,
                           userInfo: ["tabId": tab, "active": true])
        notifications.post(name: .rendererTextInputFocusChanged, object: nil,
                           userInfo: ["tabId": UUID(), "focused": true])
        #expect(surface.validateMenuItem(copy))

        notifications.post(name: .rendererTextInputFocusChanged, object: nil,
                           userInfo: ["tabId": tab, "focused": true])
        #expect(!surface.validateMenuItem(copy))
    }

    @Test @MainActor func restoresOnlyTheActiveTabWithoutTakingAddressBarFocus() async {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 300),
            styleMask: .titled, backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let first = RendererSurfaceHostView(frame: NSRect(x: 0, y: 0, width: 400, height: 220))
        let second = RendererSurfaceHostView(frame: first.frame)
        let address = NSTextField(frame: NSRect(x: 20, y: 240, width: 360, height: 28))
        window.contentView?.addSubview(first)
        window.contentView?.addSubview(second)
        window.contentView?.addSubview(address)
        second.allowsInput = false

        #expect(window.makeFirstResponder(first))
        second.allowsInput = true
        first.allowsInput = false
        #expect(window.firstResponder !== first)
        #expect(window.makeFirstResponder(second))

        first.allowsInput = true
        second.allowsInput = false
        await drainMainQueue()
        #expect(window.firstResponder === first)

        // The second Tab becomes inactive again before its restore can run.
        second.allowsInput = true
        first.allowsInput = false
        first.allowsInput = true
        second.allowsInput = false
        await drainMainQueue()
        #expect(window.firstResponder === first)

        first.allowsInput = false
        #expect(window.makeFirstResponder(address))
        let addressEditor = window.firstResponder
        first.allowsInput = true
        await drainMainQueue()
        #expect(window.firstResponder === addressEditor)
    }

    private func drainMainQueue() async {
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async { continuation.resume() }
        }
    }
}
