package io.actrium.app.home

/**
 * Normalizes raw address-bar input and routes it to a loadable destination.
 * Pure logic, no Android dependencies; the shell stays free of address rules.
 *
 * Mirrors the macOS navigation entry points:
 *  - a standalone `ri_…` invite code goes through the Realm flow before any
 *    address/search interpretation;
 *  - actr:// links keep their `args` invite for extraction by the Realm flow;
 *  - about: system pages (macOS SystemTabType + Windows NavigationPolicy)
 *    are case-insensitive and normalized to their canonical lowercase URL;
 *  - local .actr paths and file:// URIs stay untouched;
 *  - bare domains are upgraded to https.
 */
sealed interface AddressEntry {
    /** Standalone invite code typed into the address bar. */
    data class StandaloneInvite(val code: String) : AddressEntry

    /** A Realm address, possibly carrying an `args` invite. */
    data class Realm(val address: String) : AddressEntry

    /** A built-in about: system page (start page, history, bookmarks, ...).
     *  [address] is the canonical page address; a Discovery page keeps the
     *  source tab it was opened for (`about:actr-discovery/<tabId>`). */
    data class System(val page: SystemPage, val address: String = page.aboutUrl) : AddressEntry

    /** A local .actr package file path. */
    data class LocalPackage(val path: String) : AddressEntry

    /** An http(s) address, loaded by the content-area WebView. */
    data class Web(val url: String) : AddressEntry

    /** Input that cannot be routed anywhere (e.g. bare search keywords). */
    data class Unsupported(val input: String) : AddressEntry

    companion object {

        fun parse(raw: String): AddressEntry? {
            val input = raw.trim()
            if (input.isEmpty()) return null
            if (input.startsWith("ri_")) return AddressEntry.StandaloneInvite(input)
            if (input.startsWith("actr://")) return AddressEntry.Realm(input)
            if (input.startsWith("about:", ignoreCase = true)) {
                val page = SystemPage.fromAddress(input) ?: return AddressEntry.Unsupported(input)
                return AddressEntry.System(page, SystemPage.canonicalAddress(input))
            }
            if (input.startsWith("/") || input.startsWith("file://")) {
                val path = input.removePrefix("file://")
                return if (path.endsWith(".actr", ignoreCase = true)) {
                    AddressEntry.LocalPackage(path)
                } else {
                    AddressEntry.Unsupported(input)
                }
            }
            if (input.startsWith("http://") || input.startsWith("https://")) {
                return AddressEntry.Web(input)
            }
            if (input.contains("://")) return AddressEntry.Unsupported(input)
            if (input.endsWith(".actr", ignoreCase = true)) return AddressEntry.LocalPackage(input)
            // Bare host input: a domain becomes https, anything else (plain
            // keywords) has no search provider wired yet.
            if (input.contains('.') && !input.contains(' ')) return AddressEntry.Web("https://$input")
            return AddressEntry.Unsupported(input)
        }
    }
}
