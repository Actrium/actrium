import WebKit

/// The WebView receives plain text only. File identity and all writes stay in the host.
@MainActor
final class GuestTextEditor: NSObject, WKNavigationDelegate {
    let view: WKWebView
    let document: TextFileEdit
    private var loading: CheckedContinuation<Void, Error>?
    private var attempt: Progress?
    var saving: Bool { attempt != nil }

    enum Failure: LocalizedError {
        case load, snapshot

        var errorDescription: String? {
            switch self {
            case .load: "Could not load the text editor."
            case .snapshot: "Could not read the edited text. Finish any active input and try again."
            }
        }
    }

    init(document: TextFileEdit) throws {
        self.document = document
        guard let url = Bundle.main.url(forResource: "text-editor", withExtension: "js") else { throw Failure.load }
        let script = try String(contentsOf: url, encoding: .utf8)
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.userContentController.addUserScript(WKUserScript(
            source: script, injectionTime: .atDocumentEnd, forMainFrameOnly: true, in: .defaultClient
        ))
        view = WKWebView(frame: .zero, configuration: config)
        super.init()
        view.navigationDelegate = self
        view.autoresizingMask = [.width, .height]
    }

    func load() async throws {
        let page = """
        <!doctype html><meta charset="utf-8">
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
        <style>:root{color-scheme:light dark}body{margin:0}</style><body></body>
        """
        try await withCheckedThrowingContinuation { continuation in
            loading = continuation
            view.loadHTMLString(page, baseURL: nil)
        }
        try Task.checkCancellation()
        _ = try await invoke("ActriumEditor.open(text)", arguments: ["text": document.text])
    }

    func snapshot() async throws -> String {
        guard !saving else { throw Failure.snapshot }
        attempt = Progress(totalUnitCount: 1)
        do {
            guard let text = try await invoke("return ActriumEditor.snapshot()") as? String else {
                throw Failure.snapshot
            }
            return text
        } catch is WKError {
            throw Failure.snapshot
        }
    }

    func write(_ text: String, lease: RendererFileIO.Lease) async throws -> RendererLocalFile {
        guard let attempt else { throw Failure.snapshot }
        let document = self.document
        return try await withTaskCancellationHandler {
            try await lease.perform { try document.save(text, attempt: attempt) }
        } onCancel: {
            attempt.cancel()
        }
    }

    func resume() async throws {
        defer { attempt = nil }
        _ = try await invoke("ActriumEditor.resume()")
    }

    private func invoke(_ script: String, arguments: [String: Any] = [:]) async throws -> Any? {
        try await withCheckedThrowingContinuation { continuation in
            view.callAsyncJavaScript(script, arguments: arguments, in: nil, in: .defaultClient) { result in
                continuation.resume(with: result)
            }
        }
    }

    func finish() {
        attempt?.cancel()
        loading?.resume(throwing: CancellationError())
        loading = nil
        view.stopLoading()
        view.removeFromSuperview()
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        decisionHandler(loading != nil && action.request.url?.absoluteString == "about:blank" ? .allow : .cancel)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        loading?.resume()
        loading = nil
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        loading?.resume(throwing: error)
        loading = nil
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        loading?.resume(throwing: error)
        loading = nil
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        loading?.resume(throwing: Failure.load)
        loading = nil
    }
}
