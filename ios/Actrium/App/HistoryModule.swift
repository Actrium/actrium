import Foundation
import React

private let logger = AppLogger.reactNative

/// Native module for history actions from React Native
@objc(HistoryModule)
class HistoryModule: NSObject {

    /// React Native passes `(tabId, itemId)`; the tab id is only context, so the
    /// item's real URL is resolved from the history stores by id. Reading the
    /// second argument as a URL (the old behaviour) never matched the item.
    /// Legacy entry point without window context. Kept for callers that do not
    /// supply one; the receiving window falls back to its own handling.
    @objc
    func openHistoryItem(_ tabId: String, _ itemId: String?) {
        openHistoryItem(tabId, windowId: nil, itemId: itemId)
    }

    /// Window-scoped entry point. The originating window's id is carried through
    /// so only that window opens the item instead of every mounted window.
    @objc(openHistoryItemInWindow:windowId:itemId:)
    func openHistoryItemInWindow(_ tabId: String, windowId: String, itemId: String?) {
        openHistoryItem(tabId, windowId: windowId, itemId: itemId)
    }

    private func openHistoryItem(_ tabId: String, windowId: String?, itemId: String?) {
        guard let itemId, let id = UUID(uuidString: itemId) else {
            logger.warning("[HistoryModule] Invalid history item id: \(itemId ?? "nil")")
            return
        }

        DispatchQueue.main.async {
            // Match the merge order HistoryViewModel uses: legacy SQLite rows
            // first, then the shared browser history keyed by address.
            let item = HistoryRepository().getAll().first(where: { $0.id == id })
                ?? BrowserDataRepository.shared.loadRecentHistory().first(where: { $0.id == id })
            guard let item, let url = item.appURL else {
                logger.warning("[HistoryModule] History item not found: \(itemId)")
                return
            }

            logger.info("[HistoryModule] Opening history item: \(itemId), url: \(url.absoluteString)")

            var userInfo: [String: Any] = [
                RuntimeBridgeContract.tabId: tabId,
                "itemId": itemId,
                "url": url
            ]
            if let windowId {
                userInfo[RuntimeBridgeContract.windowId] = windowId
            }
            NotificationCenter.default.post(
                name: .openHistoryItemFromRN,
                object: nil,
                userInfo: userInfo
            )
        }
    }

    @objc
    func deleteHistoryItem(_ tabId: String, _ itemId: String) {
        logger.notice("[HistoryModule] Delete history item: \(itemId) from tab: \(tabId)")

        DispatchQueue.main.async {
            NotificationCenter.default.post(
                name: .deleteHistoryItemFromRN,
                object: nil,
                userInfo: [RuntimeBridgeContract.tabId: tabId, "itemId": itemId]
            )
        }
    }

    @objc
    func setHistoryPage(_ tabId: String, _ page: NSNumber) {
        logger.debug("[HistoryModule] Set history page: \(page.intValue) for tab: \(tabId)")

        DispatchQueue.main.async {
            NotificationCenter.default.post(
                name: .setHistoryPageFromRN,
                object: nil,
                userInfo: [RuntimeBridgeContract.tabId: tabId, "page": page]
            )
        }
    }

    @objc
    func restoreGroup(_ groupId: String) {
        logger.notice("[HistoryModule] Restore group: \(groupId)")

        DispatchQueue.main.async {
            NotificationCenter.default.post(
                name: .restoreHistoryGroupFromRN,
                object: nil,
                userInfo: ["groupId": groupId]
            )
        }
    }

    @objc
    func clearHistory() {
        logger.notice("[HistoryModule] Clear all history")

        DispatchQueue.main.async {
            NotificationCenter.default.post(
                name: .clearHistoryFromRN,
                object: nil,
                userInfo: nil
            )
        }
    }

    @objc
    static func requiresMainQueueSetup() -> Bool {
        return false
    }

    @objc
    static func moduleName() -> String! {
        return "HistoryModule"
    }
}

// MARK: - Notification Names

extension Notification.Name {
    static let openHistoryItemFromRN = Notification.Name("openHistoryItemFromRN")
    static let deleteHistoryItemFromRN = Notification.Name("deleteHistoryItemFromRN")
    static let setHistoryPageFromRN = Notification.Name("setHistoryPageFromRN")
    static let restoreHistoryGroupFromRN = Notification.Name("restoreHistoryGroupFromRN")
    static let clearHistoryFromRN = Notification.Name("clearHistoryFromRN")
}
