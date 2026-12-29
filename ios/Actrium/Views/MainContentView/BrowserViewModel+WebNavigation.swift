import Foundation

/// Navigation state reported by a web tab's WKWebView.
struct WebTabNavigationState: Equatable {
    var isLoading = false
    var canGoBack = false
    var canGoForward = false
    var hasOnlySecureContent: Bool? = nil
}

extension BrowserViewModel {
    /// True when the tab at `tabId` renders in WKWebView.
    func isWebTab(_ tabId: UUID?) -> Bool {
        guard let tabId, let tab = tabs.first(where: { $0.id == tabId }) else { return false }
        return tab.isWebPage
    }

    /// Applies a completed main-frame navigation: syncs the tab's URL/title and
    /// notifies RN. Returns the updated tab so the caller can record history.
    @discardableResult
    func handleWebNavigationFinished(tabId: UUID, url: URL?, title: String?) -> Tab? {
        guard let index = tabs.firstIndex(where: { $0.id == tabId }) else { return nil }

        if let url {
            if tabs[index].url != url {
                // A committed navigation to a different page supersedes any
                // pending Realm open; a same-address finish belongs to a load
                // already in flight and must not clear it.
                clearPendingRealmAddress(tabId)
            }
            tabs[index].url = url
            markWebURLCommitted(url, for: tabId)
            // A clicked link or redirect can land on a different page; the star
            // must follow the address the web view actually committed.
            reconcileBookmarkFlag(forTabAt: index)
        }
        let normalizedTitle = title?.trimmingCharacters(in: .whitespacesAndNewlines)
        let usableTitle = (normalizedTitle?.isEmpty == false) ? normalizedTitle : nil
        if let usableTitle {
            tabs[index].title = usableTitle
        }

        NotificationCenter.default.post(
            name: .tabUpdatedFromNative,
            object: nil,
            userInfo: tabUpdatedUserInfo(
                tabId: tabId,
                title: usableTitle,
                icon: nil,
                appUrl: url
            )
        )
        scheduleSaveTabs()
        return tabs[index]
    }

    /// Applies a committed URL change (redirect, SPA history navigation).
    func handleWebURLChanged(tabId: UUID, url: URL?) {
        guard let url, let index = tabs.firstIndex(where: { $0.id == tabId }) else { return }
        guard tabs[index].url != url else {
            // The display already shows this address; still pin it as committed
            // in case an earlier request had left it uncommitted.
            markWebURLCommitted(url, for: tabId)
            return
        }

        // A redirect or SPA history navigation to a different address supersedes
        // any pending Realm open for this tab.
        clearPendingRealmAddress(tabId)
        tabs[index].url = url
        markWebURLCommitted(url, for: tabId)
        // Redirects and SPA history navigation also change the address; keep
        // the star in sync with whatever the web view committed.
        reconcileBookmarkFlag(forTabAt: index)
        NotificationCenter.default.post(
            name: .tabUpdatedFromNative,
            object: nil,
            userInfo: tabUpdatedUserInfo(tabId: tabId, title: nil, icon: nil, appUrl: url)
        )
        scheduleSaveTabs()
    }

    func handleWebLoadingChanged(tabId: UUID, isLoading: Bool) {
        updateWebNavigationState(tabId) { $0.isLoading = isLoading }
    }

    func handleWebSecureContentChanged(tabId: UUID, hasOnlySecureContent: Bool?) {
        updateWebNavigationState(tabId) { $0.hasOnlySecureContent = hasOnlySecureContent }
    }

    func handleWebNavigationStateChanged(tabId: UUID, canGoBack: Bool, canGoForward: Bool) {
        updateWebNavigationState(tabId) {
            $0.canGoBack = canGoBack
            $0.canGoForward = canGoForward
        }
    }

    /// A page asked to open a new window (`target="_blank"`, `window.open`).
    /// There is no separate web-tab creation flow yet, so the address loads in
    /// the current tab, matching the macOS shell.
    func handleWebOpenNewWindow(tabId: UUID, url: URL) {
        guard isWebTab(tabId),
              let holder = webViewHolderManager.existingHolder(for: tabId) else { return }
        holder.load(url)
    }

    private func updateWebNavigationState(
        _ tabId: UUID,
        _ mutate: (inout WebTabNavigationState) -> Void
    ) {
        var state = webNavigationState[tabId] ?? WebTabNavigationState()
        mutate(&state)
        if webNavigationState[tabId] != state {
            webNavigationState[tabId] = state
        }
    }
}
