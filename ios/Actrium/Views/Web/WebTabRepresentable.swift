import SwiftUI
import WebKit

/// Bridges the tab's persistent `WKWebViewHolder` into SwiftUI.
///
/// `makeUIView` returns the holder's web view, not a fresh one, so the page
/// survives tab switches. `dismantleUIView` intentionally leaves the holder
/// registered with the manager, keeping the page alive while another tab is
/// visible.
struct WebTabRepresentable: UIViewRepresentable {
    let tab: Tab
    @ObservedObject var viewModel: BrowserViewModel
    var historyVM: HistoryViewModel?
    let containerSize: CGSize

    func makeCoordinator() -> Coordinator {
        Coordinator(tab: tab, viewModel: viewModel, historyVM: historyVM)
    }

    func makeUIView(context: Context) -> WKWebView {
        let holder = viewModel.webViewHolderManager.holder(for: tab.id)
        context.coordinator.bind(holder)

        let webView = holder.webView
        // The holder's web view may still be attached to a previous SwiftUI
        // container; detach it before this representable takes ownership.
        webView.removeFromSuperview()
        webView.translatesAutoresizingMaskIntoConstraints = true
        webView.autoresizingMask = [.flexibleWidth, .flexibleHeight]

        if containerSize.width > 0 && containerSize.height > 0 {
            webView.frame = CGRect(origin: .zero, size: containerSize)
            webView.bounds = CGRect(origin: .zero, size: containerSize)
        }
        holder.updatePhoneViewportInsets()

        holder.loadIfNeeded(tab.url)
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {
        context.coordinator.tab = tab
        context.coordinator.historyVM = historyVM
        if let holder = context.coordinator.holder {
            context.coordinator.bind(holder)
            holder.updatePhoneViewportInsets()
        }

        guard containerSize.width > 0 && containerSize.height > 0 else { return }
        let frame = CGRect(origin: .zero, size: containerSize)
        if webView.frame != frame {
            webView.frame = frame
            webView.bounds = frame
        }

        context.coordinator.holder?.loadIfNeeded(tab.url)
    }

    @MainActor
    final class Coordinator {
        var tab: Tab
        let viewModel: BrowserViewModel
        var historyVM: HistoryViewModel?
        weak var holder: WKWebViewHolder?

        init(tab: Tab, viewModel: BrowserViewModel, historyVM: HistoryViewModel?) {
            self.tab = tab
            self.viewModel = viewModel
            self.historyVM = historyVM
        }

        func bind(_ holder: WKWebViewHolder) {
            self.holder = holder

            // Capture the window's model (weakly) and the tab id by value, not
            // this coordinator. The holder outlives the SwiftUI representable
            // while another tab is visible, so in-flight redirects must still
            // update the model after the coordinator is released.
            let tabId = tab.id
            let viewModel = self.viewModel
            let historyVM = self.historyVM

            holder.onNavigationFinished = { [weak viewModel, weak historyVM, weak holder] url, title in
                guard let viewModel else { return }
                let updated = viewModel.handleWebNavigationFinished(
                    tabId: tabId,
                    url: url,
                    title: title
                )
                viewModel.handleWebSecureContentChanged(
                    tabId: tabId,
                    hasOnlySecureContent: holder?.webView.hasOnlySecureContent
                )
                if let historyVM, let updated, let url {
                    historyVM.recordVisit(tab: updated)
                }
            }

            holder.onURLChanged = { [weak viewModel, weak holder] url in
                guard let viewModel, let url else { return }
                viewModel.handleWebURLChanged(tabId: tabId, url: url)
                viewModel.handleWebSecureContentChanged(
                    tabId: tabId,
                    hasOnlySecureContent: holder?.webView.hasOnlySecureContent
                )
            }

            holder.onLoadingStateChanged = { [weak viewModel] isLoading in
                guard let viewModel else { return }
                viewModel.handleWebLoadingChanged(tabId: tabId, isLoading: isLoading)
            }

            holder.onNavigationStateChanged = { [weak viewModel] canGoBack, canGoForward in
                guard let viewModel else { return }
                viewModel.handleWebNavigationStateChanged(
                    tabId: tabId,
                    canGoBack: canGoBack,
                    canGoForward: canGoForward
                )
            }

            holder.onOpenNewWindow = { [weak viewModel] url in
                guard let viewModel else { return }
                viewModel.handleWebOpenNewWindow(tabId: tabId, url: url)
            }
        }
    }
}
