package io.actrium.app.home

/**
 * Chooses which tab a verified Realm Front loads into.
 *
 * A Realm keeps a canonical tab id (`realmName`) so navigating to the same
 * address from another page reuses that tab. The blank state (`active ==
 * null`) is different: "Open in New Tab", the overview's new-tab button, and a
 * fresh start page tab all mean the user asked for a new tab, so the
 * navigation must allocate a fresh id instead of replacing the Realm's
 * existing tab.
 *
 * A tab that already carries the resolved address (a duplicated or restored
 * tab) is loaded in place, keeping its own id and history.
 *
 * A back/forward restore carries the tab it was started from ([restoreTabId])
 * and always wins: the restored page belongs to that tab's history, so it must
 * not be redirected into the Realm's canonical tab.
 */
internal object RealmTabTargetPolicy {

    fun targetTabId(
        active: GuestTabStore.GuestTab?,
        realmName: String,
        address: String,
        restoreTabId: String? = null,
        freshTabId: () -> String,
    ): String = when {
        restoreTabId != null -> restoreTabId
        active == null -> freshTabId()
        active.tabId == realmName -> active.tabId
        active.address == address -> active.tabId
        else -> realmName
    }
}
