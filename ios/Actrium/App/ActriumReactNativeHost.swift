import Foundation
import React

private let logger = AppLogger.reactNative

/// Thin facade over `RuntimeInstancePool`, kept so existing call sites keep
/// their entry points. All factory/bridge/view-cache state now lives in
/// per-fingerprint `RuntimeInstance`s; this type only routes.
final class ActriumReactNativeHost {
    static let shared = ActriumReactNativeHost()

    private init() {
        logger.notice("🏗️ [Native] ActriumReactNativeHost Initialize")
    }

    /// Returns the root view for a tab, routed to the runtime instance that
    /// owns `fingerprint` (creating the instance on first use).
    func viewForTab(
        tabId: UUID,
        windowId: UUID,
        fingerprint: String,
        initialProperties: [String: Any]
    ) -> UIView {
        RuntimeInstancePool.shared
            .instance(for: tabId, windowId: windowId, fingerprint: fingerprint)
            .loadContent(tabId: tabId, windowId: windowId, config: initialProperties)
    }

    func removeViewForTab(tabId: UUID, windowId: UUID) {
        RuntimeInstancePool.shared.destroyTab(tabId: tabId, windowId: windowId)
    }

    func removeViewsForWindow(windowId: UUID) {
        RuntimeInstancePool.shared.destroyWindow(windowId: windowId)
    }

    /// The root view already created for a tab, if any.
    /// Snapshotting reads through this so it can never instantiate a view as a
    /// side effect.
    func cachedViewForTab(tabId: UUID, windowId: UUID) -> UIView? {
        RuntimeInstancePool.shared.cachedView(tabId: tabId, windowId: windowId)
    }

    /// Legacy multi-tab host (`ReactNativeTabHostView`): one uncached root
    /// view on the fixed `legacy.host` instance, preserving its previous
    /// single-root behavior.
    func createRootView(
        initialProperties: [String: Any],
        fingerprint: String = RuntimeInstancePool.legacyHostFingerprint
    ) -> UIView {
        RuntimeInstancePool.shared
            .instance(for: fingerprint)
            .createRootView(initialProperties: initialProperties)
    }

    func evaluateScript(_ code: String, tabId: UUID, windowId: UUID? = nil) {
        RuntimeInstancePool.shared.executeJS(tabId: tabId, windowId: windowId, code: code)
    }

    /// Pushes the tab's native foreground state into its cached React root.
    /// The root view survives the user switching away, so the Guest cannot
    /// infer that it lost the foreground from a remount or a prop refresh.
    func updateTabForeground(tabId: UUID, windowId: UUID, isForeground: Bool) {
        guard let instance = RuntimeInstancePool.shared.instance(
            hosting: tabId,
            windowId: windowId
        ) else { return }
        instance.emitDeviceEvent("onPropsUpdate", body: [
            "tabId": tabId.uuidString,
            "isOverviewMode": !isForeground,
        ])
    }
}
