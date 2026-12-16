package io.actrium.app.home

import io.actrium.app.core.actr.ActrLinkInvite
import org.junit.Assert.assertEquals
import org.junit.Test

class PageMenuTest {

    @Test
    fun openInNewTabClearsTheActiveTabBeforeNavigating() {
        val events = mutableListOf<String>()

        PageMenuPolicy.openInNewTab(
            "https://example.com/page",
            clearActiveTab = { events += "clearActiveTab" },
            navigate = { address -> events += "navigate:$address" },
        )

        assertEquals(listOf("clearActiveTab", "navigate:https://example.com/page"), events)
    }

    @Test
    fun favoriteAddressStripsInviteArgsAndFallsBackToThePageAddress() {
        val stripped = mapOf("https://example.com/?args=ri_secret" to "https://example.com/")
        val strip: (String) -> String? = { address -> stripped[address] }

        assertEquals(
            "https://example.com/",
            PageMenuPolicy.favoriteAddress("https://example.com/?args=ri_secret", strip),
        )
        // Addresses the stripper leaves alone keep the page address.
        assertEquals(
            "https://example.com/docs",
            PageMenuPolicy.favoriteAddress("https://example.com/docs", strip),
        )
        // A rejected or emptied result also falls back to the page address.
        assertEquals(
            "https://example.com/null",
            PageMenuPolicy.favoriteAddress("https://example.com/null", stripInviteArgs = { null }),
        )
        assertEquals(
            "https://example.com/empty",
            PageMenuPolicy.favoriteAddress("https://example.com/empty", stripInviteArgs = { "" }),
        )
        assertEquals(
            "https://example.com/plain",
            PageMenuPolicy.favoriteAddress(
                "https://example.com/plain",
                ActrLinkInvite::strippingInviteArgs,
            ),
        )
    }
}
