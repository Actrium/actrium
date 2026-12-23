package io.actrium.app.home

/**
 * Built-in browser pages addressed by the about: scheme, aligned with macOS
 * SystemTabType and Windows NavigationPolicy (case-insensitive, trimmed).
 */
enum class SystemPage(
    val aboutUrl: String,
    val title: String,
    val appType: String,
) {
    StartPage("about:blank", "New Tab", "startPage"),
    History("about:history", "History", "history"),
    Bookmarks("about:bookmarks", "Bookmarks", "bookmarks"),
    Debug("about:debug", "Debug", "debug"),
    ActrDiscovery("about:actr-discovery", "ACTR Discovery", "actrDiscovery"),
    ;

    val tabId: String get() = "system:$appType"

    companion object {
        /** Dedicated renderer-pool origin for built-in system pages. */
        const val SYSTEM_PAGE_FINGERPRINT = "io.actrium.system"

        /** `about:actr-discovery/<sourceTabId>` names the tab to inspect. */
        private const val ACTR_DISCOVERY_PREFIX = "about:actr-discovery/"

        fun fromAddress(raw: String): SystemPage? {
            val canonical = raw.trim().lowercase()
            if (canonical.startsWith(ACTR_DISCOVERY_PREFIX)) return ActrDiscovery
            return entries.firstOrNull { it.aboutUrl == canonical }
        }

        /** The source tab named by a Discovery page's address, if any. The
         *  page prefix is case-insensitive; the tab id keeps its own case
         *  because a Realm tab id embeds the address it was resolved from. */
        fun discoverySource(address: String): String? {
            val trimmed = address.trim()
            if (!trimmed.startsWith(ACTR_DISCOVERY_PREFIX, ignoreCase = true)) return null
            return trimmed.substring(ACTR_DISCOVERY_PREFIX.length).takeIf { it.isNotEmpty() }
        }

        /** The canonical page address, keeping a Discovery source suffix. */
        fun canonicalAddress(raw: String): String {
            val page = fromAddress(raw) ?: return raw.trim().lowercase()
            if (page != ActrDiscovery) return page.aboutUrl
            val source = discoverySource(raw) ?: return page.aboutUrl
            return "$ACTR_DISCOVERY_PREFIX$source"
        }
    }
}
