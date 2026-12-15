package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HomeContentResumeTest {

    private fun guestTab(tabId: String, loaded: Boolean): GuestTabStore.GuestTab =
        GuestTabStore.GuestTab(
            tabId = tabId,
            title = "Guest",
            address = "actr://$tabId.example/echo",
            fingerprint = if (loaded) "example.com" else null,
            packageBytes = if (loaded) byteArrayOf(1, 2, 3) else null,
            profileJson = if (loaded) "{}" else null,
            frontRevision = if (loaded) "revision-1" else null,
        )

    @Test
    fun selectingLoadedGuestTabAfterStartPageShowsGuestAndDismissesStartPage() {
        // 1-2: the start page overlay is showing; no tab owns the content area.
        val guest = guestTab("realm", loaded = true)

        // 3-4: the overview selects the still-open guest tab; on resume the
        // loaded guest takes over the content area, so the start page overlay
        // must be dismissed instead of covering it.
        val resume = HomeContentResumePolicy.resolve(active = guest, displayedTabId = null)

        assertEquals(HomeContentResume.ShowLoadedGuest(guest), resume)
        assertTrue(HomeContentResumePolicy.dismissesStartPage(resume))
    }

    @Test
    fun keepingTheDisplayedTabLeavesTheStartPageAlone() {
        val guest = guestTab("realm", loaded = true)

        val resume = HomeContentResumePolicy.resolve(active = guest, displayedTabId = guest.tabId)

        assertEquals(HomeContentResume.Keep, resume)
        assertFalse(HomeContentResumePolicy.dismissesStartPage(resume))
    }

    @Test
    fun noActiveTabShowsTheStartPage() {
        val resume = HomeContentResumePolicy.resolve(active = null, displayedTabId = "stale-web-tab")

        assertEquals(HomeContentResume.StartPage, resume)
        assertFalse(HomeContentResumePolicy.dismissesStartPage(resume))
    }

    @Test
    fun unloadedTabNavigatesThroughTheVerifiedPathAndDismissesTheStartPage() {
        val guest = guestTab("realm", loaded = false)

        val resume = HomeContentResumePolicy.resolve(active = guest, displayedTabId = null)

        assertEquals(HomeContentResume.Navigate(guest.address), resume)
        assertTrue(HomeContentResumePolicy.dismissesStartPage(resume))
    }
}
