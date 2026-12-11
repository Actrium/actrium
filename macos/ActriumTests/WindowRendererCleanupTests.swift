import Foundation
import Testing
@testable import Actrium

@MainActor
struct WindowRendererCleanupTests {
    @Test func closingSecondaryWindowReleasesOnlyItsRendererTabs() throws {
        let owner = BrowserViewModel(saveBrowserSession: { _, _ in })
        let secondary = BrowserViewModel(saveBrowserSession: { _, _ in })
        let survivor = owner.addNewTab(focusAddressBar: false)
        let sibling = secondary.addNewTab(focusAddressBar: false)
        let exclusive = secondary.addNewTab(focusAddressBar: false)
        let pool = RendererProcessPool.shared
        defer {
            owner.releaseRuntimeForWindowClose()
            secondary.releaseRuntimeForWindowClose()
        }
        let fingerprint = survivor.id.uuidString
        let shared = try pool.allocateRenderer(for: survivor.id, fingerprint: fingerprint)
        #expect(try pool.allocateRenderer(for: sibling.id, fingerprint: fingerprint) == shared)
        _ = try pool.allocateRenderer(for: exclusive.id, fingerprint: exclusive.id.uuidString)
        let exclusiveWorker = try #require(pool.worker(for: exclusive.id))
        let originalTabs = secondary.tabs.map(\.id)

        secondary.releaseRuntimeForWindowClose()

        #expect(pool.rendererIdentifier(for: sibling.id) == nil)
        #expect(pool.rendererIdentifier(for: exclusive.id) == nil)
        #expect(exclusiveWorker.tabs.isEmpty)
        #expect(pool.rendererIdentifier(for: survivor.id) == shared)
        #expect(pool.worker(for: survivor.id)?.tabs == [survivor.id])
        #expect(secondary.tabs.map(\.id) == originalTabs)
    }
}
