import UIKit
import WebKit

/// Keeps one `WKWebViewHolder` per tab id so switching tabs preserves the page
/// and its scroll position instead of reloading.
///
/// Each browser window owns its own manager: restored tab UUIDs can repeat
/// across iPad windows, and a WKWebView must belong to exactly one window.
@MainActor
final class WKWebViewHolderManager {
    private var holders: [UUID: WKWebViewHolder] = [:]
    private let processPool = WKProcessPool()

    init() {}

    /// Returns the tab's holder, creating one on first use.
    func holder(for tabId: UUID) -> WKWebViewHolder {
        if let existing = holders[tabId] {
            return existing
        }
        let holder = WKWebViewHolder(processPool: processPool)
        holders[tabId] = holder
        return holder
    }

    func existingHolder(for tabId: UUID) -> WKWebViewHolder? {
        holders[tabId]
    }

    func remove(tabId: UUID) {
        guard let holder = holders.removeValue(forKey: tabId) else { return }
        holder.webView.stopLoading()
        holder.teardown()
    }

    /// Drops every holder except the active tab's. Falling back to a tab
    /// afterwards creates a fresh holder, which reloads its URL.
    func releaseInactiveWebViews(keeping activeTabId: UUID?) {
        let inactiveIds = holders.keys.filter { $0 != activeTabId }
        for tabId in inactiveIds {
            remove(tabId: tabId)
        }
    }

    func takeSnapshot(for tabId: UUID, completion: @escaping @MainActor (UIImage) -> Void) {
        existingHolder(for: tabId)?.takeSnapshot(completion: completion)
    }
}
