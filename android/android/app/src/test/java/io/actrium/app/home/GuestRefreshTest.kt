package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Test

class GuestRefreshTest {

    private fun guestTab(loaded: Boolean): GuestTabStore.GuestTab =
        GuestTabStore.GuestTab(
            tabId = "realm",
            title = "Guest",
            address = "actr://realm.example/echo",
            fingerprint = if (loaded) "example.com" else null,
            packageBytes = if (loaded) byteArrayOf(1, 2, 3) else null,
            profileJson = if (loaded) "{}" else null,
            frontRevision = if (loaded) "revision-1" else null,
        )

    @Test
    fun loadedGuestIsRebuiltLocallyInsteadOfResolvingItsRealmAgain() {
        val guest = guestTab(loaded = true)

        val refresh = GuestRefreshPolicy.resolve(currentWebTabId = null, active = guest)

        assertEquals(GuestRefresh.LoadedGuest(guest), refresh)
    }

    @Test
    fun unloadedTabFallsBackToTheVerifiedNavigationPath() {
        val guest = guestTab(loaded = false)

        val refresh = GuestRefreshPolicy.resolve(currentWebTabId = null, active = guest)

        assertEquals(GuestRefresh.Navigate(guest.address), refresh)
    }

    @Test
    fun webContentReloadsTheWebView() {
        val refresh = GuestRefreshPolicy.resolve(currentWebTabId = "web", active = guestTab(loaded = true))

        assertEquals(GuestRefresh.Web, refresh)
    }

    @Test
    fun noActiveTabHasNothingToRefresh() {
        val refresh = GuestRefreshPolicy.resolve(currentWebTabId = null, active = null)

        assertEquals(GuestRefresh.Ignored, refresh)
    }
}
