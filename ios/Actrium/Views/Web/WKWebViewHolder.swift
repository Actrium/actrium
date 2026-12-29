import UIKit
import WebKit

private let logger = AppLogger.ui

private final class FullBleedWKWebView: WKWebView {
    var onWindowOrLayoutChange: (() -> Void)?

    override func didMoveToWindow() {
        super.didMoveToWindow()
        onWindowOrLayoutChange?()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        onWindowOrLayoutChange?()
    }
}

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

        let customWebView = FullBleedWKWebView(frame: .zero, configuration: configuration)
        webView = customWebView
        super.init()
        customWebView.onWindowOrLayoutChange = { [weak self] in
            self?.updatePhoneViewportInsets()
        }

        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.allowsBackForwardNavigationGestures = true
        webView.isOpaque = true
        webView.backgroundColor = .white
        webView.scrollView.backgroundColor = .white
        // On iPhone `PhoneMainView` ignores container safe areas so the web view
        // runs full-bleed behind the status bar, the floating top toolbar, and
        // the home indicator. Because SwiftUI strips `safeAreaInsets` on that
        // container, apply the window's top safe area plus the floating top
        // toolbar height and the window's bottom safe area via
        // `obscuredContentInsets` (so WebKit offsets CSS `fixed` / `sticky`
        // bars below the top controls and above the home indicator while still
        // scrolling page content underneath both) and matching scroll insets.
        if UIDevice.current.userInterfaceIdiom == .phone {
            webView.scrollView.contentInsetAdjustmentBehavior = .never
        }
        updatePhoneViewportInsets()

        observeWebViewState()
    }

    func updatePhoneViewportInsets() {
        guard UIDevice.current.userInterfaceIdiom == .phone else { return }
        let fallbackWindow = UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .flatMap(\.windows)
            .first(where: \.isKeyWindow)
            ?? UIApplication.shared.connectedScenes
                .compactMap { $0 as? UIWindowScene }
                .flatMap(\.windows)
                .first
        let window = webView.window ?? fallbackWindow
        let windowInsets = window?.safeAreaInsets ?? .zero
        let statusBarFallback = window?.windowScene?.statusBarManager?.statusBarFrame.height ?? 0
        let statusBarTop = max(windowInsets.top, statusBarFallback)
        let topInset = statusBarTop + ActriumTheme.Metrics.iosTopToolbarInset
        let bottomInset = windowInsets.bottom
        let insets = UIEdgeInsets(
            top: topInset,
            left: windowInsets.left,
            bottom: bottomInset,
            right: windowInsets.right
        )

        if #available(iOS 26.0, *) {
            if webView.obscuredContentInsets != insets {
                webView.obscuredContentInsets = insets
            }
        }
        if webView.scrollView.contentInset != insets {
            let previousTop = webView.scrollView.contentInset.top
            let wasAtInitialTop = webView.scrollView.contentOffset.y <= -previousTop + 1
            webView.scrollView.contentInset = insets
            webView.scrollView.verticalScrollIndicatorInsets = insets
            if wasAtInitialTop {
                webView.scrollView.contentOffset = CGPoint(
                    x: webView.scrollView.contentOffset.x,
                    y: -insets.top
                )
            }
        }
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
        guard webView.window != nil, webView.bounds.width > 0, webView.bounds.height > 0 else { return }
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
        notifyNavigationState()
        // While a load is in flight `webView.url` is the provisional
        // destination (and back/forward can move the history cursor before the
        // load commits), so only a settled change — a `pushState`/`replaceState`
        // — is reported here. `didCommit` reports the committed navigation.
        guard !webView.isLoading else { return }
        adoptLiveURL(notify: true)
    }

    private func adoptLiveURL(notify: Bool) {
        guard let url = webView.url, !Self.isBlank(url) else { return }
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
        // `didCommit` is the authoritative signal that this navigation — a new
        // load or a back/forward traversal — has actually committed. Use the
        // live URL here instead of the back/forward cursor, which WebKit can
        // advance before the traversal commits.
        adoptLiveURL(notify: true)
        notifyNavigationState()
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        updateLoading(false)
        adoptLiveURL(notify: false)
        notifyNavigationState()

        guard let url = webView.url, !Self.isBlank(url) else { return }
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
