import Foundation
import React

private let logger = AppLogger.reactNative

/// Native module for bookmark actions from React Native
@objc(BookmarksModule)
class BookmarksModule: NSObject {

    /// React Native passes `(tabId, bookmarkId)`; the URL is resolved from the
    /// bookmark store by id in the owning window.
    @objc
    func openBookmark(_ tabId: String, _ bookmarkId: String) {
        logger.info("[BookmarksModule] Opening bookmark: \(bookmarkId) from tab: \(tabId)")

        DispatchQueue.main.async {
            NotificationCenter.default.post(
                name: .openBookmarkFromRN,
                object: nil,
                userInfo: [RuntimeBridgeContract.tabId: tabId, "bookmarkId": bookmarkId]
            )
        }
    }

    @objc
    func deleteBookmark(_ tabId: String, _ bookmarkId: String) {
        logger.notice("[BookmarksModule] Delete bookmark: \(bookmarkId) from tab: \(tabId)")

        DispatchQueue.main.async {
            NotificationCenter.default.post(
                name: .deleteBookmarkFromRN,
                object: nil,
                userInfo: [RuntimeBridgeContract.tabId: tabId, "bookmarkId": bookmarkId]
            )
        }
    }

    @objc
    static func requiresMainQueueSetup() -> Bool {
        return false
    }

    @objc
    static func moduleName() -> String! {
        return "BookmarksModule"
    }
}

// MARK: - Notification Names

extension Notification.Name {
    static let openBookmarkFromRN = Notification.Name("openBookmarkFromRN")
    static let deleteBookmarkFromRN = Notification.Name("deleteBookmarkFromRN")
}
