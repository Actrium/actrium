import UIKit
import WebKit

private let logger = AppLogger.ui

/// Owns a single `WKWebView` for an ordinary http/https tab.
///
/// The holder outlives SwiftUI view re-creations so switching tabs does not
/// reload the page. `WKWebViewHolderManager` keeps one holder per tab id.
@MainActor
final class WKWebViewHolder: NSObject {
    let webView: WKWebView

    /// Fired after a main-frame navigation finishes. `about:blank` is filtered.
    var onNavigationFinished: (@MainActor (URL?, String?) -> Void)?
    /// Fired when the committed URL changes (redirects, SPA push/replaceState).
    var onURLChanged: (@MainActor (URL?) -> Void)?
    /// Fired when the loading state changes.
    var onLoadingStateChanged: (@MainActor (Bool) -> Void)?
    /// Fired with the current back/forward availability.
    var onNavigationStateChanged: (@MainActor (Bool, Bool) -> Void)?
    /// Fired for `target="_blank"` style windows. The caller decides where to load.
    var onOpenNewWindow: (@MainActor (URL) -> Void)?

    private var loadedURL: URL?
    private var lastKnownURL: URL?
    private(set) var isLoading = false

    /// KVO is the public way to observe same-document navigations
    /// (`history.pushState`/`replaceState`) and back/forward availability.
    private var urlObservation: NSKeyValueObservation?
    private var canGoBackObservation: NSKeyValueObservation?
    private var canGoForwardObservation: NSKeyValueObservation?

    init(processPool: WKProcessPool?) {
        let configuration = WKWebViewConfiguration()
        if let processPool {
            configuration.processPool = processPool
        }
        configuration.websiteDataStore = .default()

        webView = WKWebView(frame: .zero, configuration: configuration)
        super.init()

        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.allowsBackForwardNavigationGestures = true
        webView.isOpaque = true
        webView.backgroundColor = .white
        webView.scrollView.backgroundColor = .white

        observeWebViewState()
    }

    // MARK: - Loading

    /// Loads `url` only when the web view is not already on it. This keeps
    /// bridging tab.url back into SwiftUI from re-triggering the load.
    func loadIfNeeded(_ url: URL?) {
        guard let url, Self.isWebURL(url) else { return }
        if loadedURL == url { return }
        if let current = webView.url, current == url {
            loadedURL = url
            lastKnownURL = url
            return
        }
        load(url)
    }

    /// Forces a navigation, bypassing the loaded-URL dedupe.
    func load(_ url: URL) {
        guard Self.isWebURL(url) else { return }
        loadedURL = url
        lastKnownURL = url
        webView.load(URLRequest(url: url))
    }

    func goBack() {
        guard webView.canGoBack else { return }
        webView.goBack()
    }

    func goForward() {
        guard webView.canGoForward else { return }
        webView.goForward()
    }

    func reload() {
        webView.reload()
    }

    /// Publishes the current back/forward availability to the bound callbacks.
    func publishNavigationState() {
        notifyNavigationState()
    }

    // MARK: - Snapshot

    func takeSnapshot(completion: @escaping @MainActor (UIImage) -> Void) {
        guard webView.bounds.width > 0, webView.bounds.height > 0 else { return }
        let configuration = WKSnapshotConfiguration()
        configuration.rect = webView.bounds
        webView.takeSnapshot(with: configuration) { image, error in
            guard let image else {
                if let error {
                    logger.debug("[WKWebViewHolder] Snapshot failed: \(error.localizedDescription)")
                }
                return
            }
            Task { @MainActor in
                completion(image)
            }
        }
    }

    // MARK: - Teardown

    func teardown() {
        webView.stopLoading()
        webView.navigationDelegate = nil
        webView.uiDelegate = nil
        urlObservation?.invalidate()
        urlObservation = nil
        canGoBackObservation?.invalidate()
        canGoBackObservation = nil
        canGoForwardObservation?.invalidate()
        canGoForwardObservation = nil
        onNavigationFinished = nil
        onURLChanged = nil
        onLoadingStateChanged = nil
        onNavigationStateChanged = nil
        onOpenNewWindow = nil
    }

    // MARK: - Helpers

    private func observeWebViewState() {
        urlObservation = webView.observe(\.url, options: [.new]) { [weak self] _, _ in
            Task { @MainActor in
                self?.handleObservedURLChange()
            }
        }
        canGoBackObservation = webView.observe(\.canGoBack, options: [.new]) { [weak self] _, _ in
            Task { @MainActor in
                self?.notifyNavigationState()
            }
        }
        canGoForwardObservation = webView.observe(\.canGoForward, options: [.new]) { [weak self] _, _ in
            Task { @MainActor in
                self?.notifyNavigationState()
            }
        }
    }

    private func handleObservedURLChange() {
        adoptCurrentURL(notify: true)
        notifyNavigationState()
    }

    /// The committed address of the page WebKit is actually showing.
    ///
    /// `webView.url` reports the provisional destination as soon as a
    /// navigation starts, which would let redirect targets and late commits
    /// overwrite the tab (and its history) before they load. The back/forward
    /// list only advances on commit, so it is the source of truth to persist.
    private var committedURL: URL? {
        if let url = webView.backForwardList.currentItem?.url { return url }
        // Before the first commit the list is empty; fall back to the live URL
        // only once loading has settled so a provisional value cannot win.
        return webView.isLoading ? nil : webView.url
    }

    private func adoptCurrentURL(notify: Bool) {
        guard let url = committedURL, !Self.isBlank(url) else { return }
        loadedURL = url
        lastKnownURL = url
        if notify {
            onURLChanged?(url)
        }
    }

    private func updateLoading(_ value: Bool) {
        guard isLoading != value else { return }
        isLoading = value
        onLoadingStateChanged?(value)
    }

    private func notifyNavigationState() {
        onNavigationStateChanged?(webView.canGoBack, webView.canGoForward)
    }

    private static func isWebURL(_ url: URL) -> Bool {
        let scheme = url.scheme?.lowercased()
        return scheme == "http" || scheme == "https"
    }

    private static func isBlank(_ url: URL?) -> Bool {
        guard let url else { return true }
        return url.absoluteString == "about:blank"
    }
}

// MARK: - WKNavigationDelegate

extension WKWebViewHolder: WKNavigationDelegate {
    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        updateLoading(true)
        notifyNavigationState()
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        adoptCurrentURL(notify: true)
        notifyNavigationState()
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        updateLoading(false)
        adoptCurrentURL(notify: false)
        notifyNavigationState()

        guard let url = committedURL, !Self.isBlank(url) else { return }
        lastKnownURL = url
        onNavigationFinished?(url, webView.title)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        updateLoading(false)
        notifyNavigationState()
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        updateLoading(false)
        notifyNavigationState()
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        // The web content process was jettisoned under memory pressure. Bring
        // the last committed page back automatically.
        updateLoading(false)
        guard let lastKnownURL, !Self.isBlank(lastKnownURL) else { return }
        logger.warning("[WKWebViewHolder] Web content process terminated, reloading \(lastKnownURL.absoluteString)")
        load(lastKnownURL)
    }
}

// MARK: - WKUIDelegate

extension WKWebViewHolder: WKUIDelegate {
    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        if navigationAction.targetFrame == nil,
           let url = navigationAction.request.url,
           Self.isWebURL(url) {
            onOpenNewWindow?(url)
        }
        return nil
    }
}
