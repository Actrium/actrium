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
