package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AddressEntryTest {

    @Test
    fun parsesBuiltInAboutPages() {
        assertEquals(AddressEntry.System(SystemPage.StartPage), AddressEntry.parse("about:blank"))
        assertEquals(AddressEntry.System(SystemPage.History), AddressEntry.parse("about:history"))
        assertEquals(AddressEntry.System(SystemPage.Bookmarks), AddressEntry.parse("about:bookmarks"))
        assertEquals(AddressEntry.System(SystemPage.Debug), AddressEntry.parse("about:debug"))
        assertEquals(AddressEntry.System(SystemPage.ActrDiscovery), AddressEntry.parse("about:actr-discovery"))
    }

    @Test
    fun normalizesCaseAndWhitespace() {
        assertEquals(AddressEntry.System(SystemPage.History), AddressEntry.parse("  ABOUT:History\n"))
        assertEquals(AddressEntry.System(SystemPage.StartPage), AddressEntry.parse("About:Blank"))
        assertEquals(AddressEntry.System(SystemPage.ActrDiscovery), AddressEntry.parse("about:ACTR-Discovery"))
    }

    @Test
    fun keepsADiscoverySourceInTheAddress() {
        val address = "about:actr-discovery/123E4567-E89B-12D3-A456-426614174000"
        assertEquals(
            AddressEntry.System(SystemPage.ActrDiscovery, address),
            AddressEntry.parse("  ABOUT:ACTR-Discovery/123E4567-E89B-12D3-A456-426614174000 "),
        )
        val bare = AddressEntry.parse("about:actr-discovery/") as AddressEntry.System
        assertEquals("about:actr-discovery", bare.address)
        // The tab id keeps its case: it must match the Realm tab's own id.
        val mixedCase = "about:actr-discovery/APP-3D18@AskAway.CHAT"
        assertEquals(
            AddressEntry.System(SystemPage.ActrDiscovery, mixedCase),
            AddressEntry.parse("ABOUT:ACTR-Discovery/APP-3D18@AskAway.CHAT"),
        )
        // Only the Discovery page names a source tab; other pages take no suffix.
        assertEquals(AddressEntry.Unsupported("about:history/tab"), AddressEntry.parse("about:history/tab"))
    }

    @Test
    fun rejectsUnknownAboutPages() {
        assertEquals(AddressEntry.Unsupported("about:settings"), AddressEntry.parse("about:settings"))
        assertEquals(AddressEntry.Unsupported("about:foo bar"), AddressEntry.parse("about:foo bar"))
    }

    @Test
    fun keepsExistingRoutingRules() {
        assertNull(AddressEntry.parse("   "))
        assertEquals(AddressEntry.StandaloneInvite("ri_abc"), AddressEntry.parse("ri_abc"))
        assertEquals(AddressEntry.Realm("actr://realm.example/echo"), AddressEntry.parse("actr://realm.example/echo"))
        assertEquals(AddressEntry.Web("https://example.com"), AddressEntry.parse("https://example.com"))
        assertEquals(AddressEntry.Web("https://example.com"), AddressEntry.parse("example.com"))
        assertEquals(AddressEntry.Unsupported("plain keywords"), AddressEntry.parse("plain keywords"))
    }
}
