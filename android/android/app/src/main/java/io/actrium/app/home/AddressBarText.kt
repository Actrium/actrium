package io.actrium.app.home

/**
 * Pure rules behind the address bar's resting text. Kept off HomeActivity so
 * the rule is unit-tested on the JVM.
 *
 * The bar names the page on screen instead of exposing its URL: the document
 * title for web pages, the actr program name for guests. A page that reports
 * no name keeps its address, and editing always reveals the address itself.
 */
internal object AddressBarText {

    /**
     * The bar text while the user is not editing.
     *
     * [displayedAddress] and [displayedTitle] describe the tab the content
     * area currently shows. While a navigation is in flight that is still the
     * previous page, whose name would mislabel the address being opened, so
     * the title only applies when the displayed tab is the address itself. A
     * blank address (start page / new tab) or a blank title leaves the
     * address in place.
     */
    fun resting(address: String, displayedAddress: String?, displayedTitle: String?): String {
        if (address.isEmpty() || displayedAddress != address) return address
        return displayedTitle?.takeIf { it.isNotBlank() } ?: address
    }
}
