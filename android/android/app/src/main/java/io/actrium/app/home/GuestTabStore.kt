package io.actrium.app.home

/**
 * Process-wide list of open guest tabs. Every guest the home page loads is a
 * tab (Safari model): navigation upserts a tab, the overview lists them, and
 * exactly one tab is active at a time. `activeTabId == null` means the user
 * asked for a fresh tab and the home page should show a blank content area.
 *
 * Main-thread only: both HomeActivity and TabOverviewActivity touch it from
 * the UI thread.
 */
object GuestTabStore {

    /** Everything needed to (re)attach a tab's guest. Plain class: the byte
     *  array makes a data class's structural equality meaningless. */
    class GuestTab(
        val tabId: String,
        var title: String,
        val address: String,
        val fingerprint: String,
        val packageBytes: ByteArray,
        val profileJson: String,
    )

    private val openTabs = mutableListOf<GuestTab>()

    /** Tabs closed from the overview whose renderer sessions still need to be
     *  torn down by HomeActivity (the renderer pool lives there). */
    val pendingRendererClose = mutableSetOf<String>()

    var activeTabId: String? = null
        private set

    fun tabs(): List<GuestTab> = openTabs.toList()

    fun activeTab(): GuestTab? = openTabs.firstOrNull { it.tabId == activeTabId }

    /** Adds the tab or replaces the payload of an existing one (same tabId),
     *  keeping its position, and makes it active. */
    fun upsert(tab: GuestTab) {
        val index = openTabs.indexOfFirst { it.tabId == tab.tabId }
        if (index >= 0) {
            openTabs[index] = tab
        } else {
            openTabs.add(tab)
        }
        activeTabId = tab.tabId
    }

    /** null requests a blank new tab from the home page. */
    fun setActive(tabId: String?) {
        activeTabId = tabId?.takeIf { id -> openTabs.any { it.tabId == id } }
    }

    fun updateTitle(tabId: String, title: String) {
        openTabs.firstOrNull { it.tabId == tabId }?.title = title
    }

    /** Removes the tab and queues its renderer teardown. Closing the active
     *  tab activates its right neighbor, else the new last tab, else none. */
    fun close(tabId: String) {
        val index = openTabs.indexOfFirst { it.tabId == tabId }
        if (index < 0) return
        openTabs.removeAt(index)
        pendingRendererClose += tabId
        if (activeTabId == tabId) {
            activeTabId = openTabs.getOrNull(index)?.tabId
                ?: openTabs.lastOrNull()?.tabId
        }
    }
}
