import Foundation
import Testing
@testable import Actrium

@MainActor
struct RendererTabVisibilityTests {
    @Test func selectedTabsInEachWindowStayProtected() throws {
        let first = BrowserViewModel(saveBrowserSession: { _, _ in })
        let other = BrowserViewModel(saveBrowserSession: { _, _ in })
        let original = try #require(first.currentTabId)
        let second = first.addNewTab(focusAddressBar: false)
        let windows = [first, other]

        #expect(BrowserViewModel.backgroundLastUse(of: original, in: windows) != nil)
        #expect(BrowserViewModel.backgroundLastUse(of: second.id, in: windows) == nil)
        let otherSelected = try #require(other.currentTabId)
        #expect(BrowserViewModel.backgroundLastUse(of: otherSelected, in: windows) == nil)
        #expect(BrowserViewModel.backgroundLastUse(of: UUID(), in: windows) == nil)

        first.actriumMode = .overview
        #expect(BrowserViewModel.backgroundLastUse(of: original, in: windows) == nil)
    }

    @Test func leavingFocusUpdatesLastUseOnlyForTheFormerForegroundTab() throws {
        let window = BrowserViewModel(saveBrowserSession: { _, _ in })
        let original = try #require(window.currentTabId)
        let started = Date()
        let second = window.addNewTab(focusAddressBar: false)
        let before = try #require(BrowserViewModel.backgroundLastUse(of: original, in: [window]))
        _ = window.addNewTab(focusAddressBar: false)
        let after = try #require(BrowserViewModel.backgroundLastUse(of: second.id, in: [window]))
        #expect(before >= started)
        #expect(after >= before)
        #expect(BrowserViewModel.backgroundLastUse(of: original, in: [window]) == before)
    }
}
