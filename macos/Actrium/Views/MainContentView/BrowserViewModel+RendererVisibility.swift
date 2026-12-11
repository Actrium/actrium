import Foundation

extension BrowserViewModel {
    /// An overview can display every Front in its window. Protect all its tabs,
    /// and fail closed when ownership is unknown or changing between windows.
    static func backgroundLastUse(of tabId: UUID, in windows: [BrowserViewModel]) -> Date? {
        var lastUse: Date?
        for window in windows {
            guard let tab = window.tabs.first(where: { $0.id == tabId }) else { continue }
            guard case .focus(let focused) = window.actriumMode,
                  focused != tabId, window.currentTabId != tabId, lastUse == nil else { return nil }
            lastUse = tab.lastForegroundUse
        }
        return lastUse
    }
}
