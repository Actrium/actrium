package io.actrium.app.home

/**
 * What the address bar's refresh action does for the content already on
 * screen.
 *
 * A guest tab that still holds its verified package is rebuilt from that
 * package (macOS `reloadCurrentTab` bumps the reload nonce) instead of
 * submitting its address again: submitting re-runs the Realm funnel, which
 * reports "The Realm is retired" once the Realm is gone even though the
 * live Guest is unaffected. Only an unloaded tab, which has no package to
 * rebuild from, falls back to address resolution.
 */
internal sealed interface GuestRefresh {
    /** The WebView owns the content area. */
    data object Web : GuestRefresh

    /** Re-feed the tab's verified package as a new Front revision. */
    data class LoadedGuest(val tab: GuestTabStore.GuestTab) : GuestRefresh

    /** No local package: resolve the address through verified navigation. */
    data class Navigate(val address: String) : GuestRefresh

    /** Nothing to refresh (start page or no active tab). */
    data object Ignored : GuestRefresh
}

internal object GuestRefreshPolicy {

    fun resolve(
        currentWebTabId: String?,
        active: GuestTabStore.GuestTab?,
    ): GuestRefresh = when {
        currentWebTabId != null -> GuestRefresh.Web
        active == null -> GuestRefresh.Ignored
        active.isLoaded -> GuestRefresh.LoadedGuest(active)
        else -> GuestRefresh.Navigate(active.address)
    }
}
