package io.actrium.app.home

/**
 * Chooses which tab a verified Realm Front loads into.
 *
 * Every tab owns its own UUID, like macOS, Windows, and iOS. A Realm still
 * keeps one tab: the tab already carrying this Realm (or this address) is
 * reloaded in place, and navigating from another tab reuses that Realm's tab.
 * The blank state ("Open in New Tab", the overview's new-tab button, a fresh
 * start page tab) and a duplicated tab keep their own id instead of being
 * redirected. A back/forward restore always wins: the restored page belongs to
 * that tab's history.
 */
internal object RealmTabTargetPolicy {

    fun targetTabId(
        active: GuestTabStore.GuestTab?,
        realmName: String,
        address: String,
        restoreTabId: String? = null,
        /** An open tab already carrying this Realm, by Realm name or address. */
        existingTabId: String?,
        freshTabId: () -> String,
    ): String = when {
        restoreTabId != null -> restoreTabId
        active == null -> freshTabId()
        active.realmName == realmName || active.address == address -> active.tabId
        existingTabId != null -> existingTabId
        else -> freshTabId()
    }
}

/**
 * Ids minted before tabs carried UUIDs used the canonical `realmId@domain`
 * Realm identity as the tab id. Any id carrying `@` is one of those; web and
 * system tabs never contain it.
 */
internal fun isLegacyRealmTabId(tabId: String): Boolean = '@' in tabId
