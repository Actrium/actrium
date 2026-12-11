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

        fun fromAddress(raw: String): SystemPage? {
            val canonical = raw.trim().lowercase()
            return entries.firstOrNull { it.aboutUrl == canonical }
        }
    }
}
