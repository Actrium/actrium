import Foundation

extension Tab {
    var showsAddressSecurity: Bool {
        guard let url, systemTabType == nil, hasGuestRuntime else { return false }
        return url.scheme?.lowercased() == "actr" || url.isFileURL
    }

    /// True when this tab renders an ordinary web page (http/https) in a
    /// `WKWebView` instead of the React Native guest runtime.
    ///
    /// The check is deliberately ordered: system pages, tabs carrying any
    /// guest marker, and non-http(s) URLs all keep the RN path. This keeps
    /// welcome tabs (`htmlContent` + `unifiedScript`), Realm/legacy guests,
    /// `actr://` fronts, and empty tabs out of the web branch.
    var isWebPage: Bool {
        guard systemTabType == nil else { return false }
        guard !hasGuestRuntime else { return false }
        guard let scheme = url?.scheme?.lowercased() else { return false }
        return scheme == "http" || scheme == "https"
    }

    /// True when the tab carries any marker of an embedded guest runtime.
    /// Any one of these means the tab belongs to the RN pool, not WKWebView.
    var hasGuestRuntime: Bool {
        unifiedScript != nil
            || leftPanelScript != nil
            || rightPanelScript != nil
            || guestScript != nil
            || guestExtractedPath != nil
            || capabilityManifestJSON != nil
            || guestEntry != nil
            || htmlContent != nil
    }
}
