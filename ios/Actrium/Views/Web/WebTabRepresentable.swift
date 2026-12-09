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
        let holder = WKWebViewHolderManager.shared.holder(for: tab.id)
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

        holder.loadIfNeeded(tab.url)
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {
        context.coordinator.tab = tab
        context.coordinator.historyVM = historyVM
        if let holder = context.coordinator.holder {
            context.coordinator.bind(holder)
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

            holder.onNavigationFinished = { [weak self] url, title in
                guard let self else { return }
                let updated = self.viewModel.handleWebNavigationFinished(
                    tabId: self.tab.id,
                    url: url,
                    title: title
                )
                if let historyVM = self.historyVM, let updated, let url {
                    historyVM.recordVisit(tab: updated)
                }
            }

            holder.onURLChanged = { [weak self] url in
                guard let self, let url else { return }
                self.viewModel.handleWebURLChanged(tabId: self.tab.id, url: url)
            }

            holder.onLoadingStateChanged = { [weak self] isLoading in
                guard let self else { return }
                self.viewModel.handleWebLoadingChanged(tabId: self.tab.id, isLoading: isLoading)
            }

            holder.onNavigationStateChanged = { [weak self] canGoBack, canGoForward in
                guard let self else { return }
                self.viewModel.handleWebNavigationStateChanged(
                    tabId: self.tab.id,
                    canGoBack: canGoBack,
                    canGoForward: canGoForward
                )
            }

            holder.onOpenNewWindow = { [weak self] url in
                guard let self else { return }
                self.viewModel.handleWebOpenNewWindow(tabId: self.tab.id, url: url)
            }
        }
    }
}
