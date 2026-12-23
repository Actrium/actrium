package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class RealmTabTargetPolicyTest {

    private val realmName = "realm@example.com"
    private val address = "actr://realm.example.com/echo"

    private fun guestTab(tabId: String, tabAddress: String = address): GuestTabStore.GuestTab =
        GuestTabStore.GuestTab(
            tabId = tabId,
            title = "Guest",
            address = tabAddress,
            fingerprint = null,
            packageBytes = null,
            profileJson = null,
        )

    @Test
    fun blankStateAllocatesAFreshTabForOpenInNewTab() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = null,
            realmName = realmName,
            address = address,
            freshTabId = { "fresh-tab" },
        )

        assertEquals("fresh-tab", target)
    }

    @Test
    fun theRealmsCanonicalTabIsReloadedInPlace() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = guestTab(realmName),
            realmName = realmName,
            address = address,
            freshTabId = { "fresh-tab" },
        )

        assertEquals(realmName, target)
    }

    @Test
    fun aDuplicatedTabOfTheSameAddressKeepsItsOwnId() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = guestTab("copy-tab"),
            realmName = realmName,
            address = address,
            freshTabId = { "fresh-tab" },
        )

        assertEquals("copy-tab", target)
    }

    @Test
    fun navigatingFromAnotherPagesReusesTheRealmsCanonicalTab() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = guestTab("web-tab", tabAddress = "https://example.com/page"),
            realmName = realmName,
            address = address,
            freshTabId = { "fresh-tab" },
        )

        assertEquals(realmName, target)
        assertFalse(target == "web-tab")
    }

    @Test
    fun aHistoryRestoreKeepsTheTabItStartedFrom() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = guestTab("web-tab", tabAddress = "https://example.com/page"),
            realmName = realmName,
            address = address,
            restoreTabId = "web-tab",
            freshTabId = { "fresh-tab" },
        )

        assertEquals("web-tab", target)
    }
}
