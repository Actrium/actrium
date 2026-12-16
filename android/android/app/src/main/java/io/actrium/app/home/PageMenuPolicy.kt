package io.actrium.app.home

/**
 * Pure rules behind the address-bar page menu. Kept off HomeActivity so the
 * menu's bookmark toggle and "Open in New Tab" contracts are unit-tested on
 * the JVM.
 */
internal object PageMenuPolicy {

    /**
     * The address a Favorite is keyed by. Invite arguments are never
     * persisted — the bookmark sheet strips them on save — so the toggle's
     * contains/remove lookup and the sheet's draft address all use the
     * stripped form; otherwise a page opened through an invite link could
     * never be un-bookmarked and saving it again would add a duplicate row.
     */
    fun favoriteAddress(
        pageAddress: String,
        stripInviteArgs: (String) -> String?,
    ): String = stripInviteArgs(pageAddress)?.takeIf { it.isNotEmpty() } ?: pageAddress

    /**
     * Applies "Open in New Tab". The navigation that follows converts the
     * active tab in place, so the active tab is cleared first and this opens
     * a fresh tab instead of replacing the page on screen — the same contract
     * as the tab overview's Open in New Tab request.
     */
    fun openInNewTab(
        address: String,
        clearActiveTab: () -> Unit,
        navigate: (String) -> Unit,
    ) {
        clearActiveTab()
        navigate(address)
    }
}
