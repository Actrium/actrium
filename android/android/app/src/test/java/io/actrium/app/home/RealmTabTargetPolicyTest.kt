package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RealmTabTargetPolicyTest {

    private val realmName = "app-3d18fe44b5b88ca9a61e6ed768665a97@afp-dev.askaway.chat"
    private val address = "actr://afp-dev.askaway.chat/app-3d18fe44b5b88ca9a61e6ed768665a97"
    private val realmTabId = "6a2f0c48-9f6e-4b5a-8d2f-5f1c0e7a4b11"

    private fun guestTab(
        tabId: String,
        tabAddress: String = address,
        realm: String? = null,
    ): GuestTabStore.GuestTab = GuestTabStore.GuestTab(
        tabId = tabId,
        title = "Guest",
        address = tabAddress,
        realmName = realm,
        fingerprint = null,
        packageBytes = null,
        profileJson = null,
    )

    @Test
    fun blankStateAllocatesAFreshUuidForOpenInNewTab() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = null,
            realmName = realmName,
            address = address,
            existingTabId = null,
            freshTabId = { "fresh-tab" },
        )

        assertEquals("fresh-tab", target)
    }

    @Test
    fun theOpenRealmTabKeepsItsUuid() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = guestTab(realmTabId, realm = realmName),
            realmName = realmName,
            address = address,
            existingTabId = realmTabId,
            freshTabId = { "fresh-tab" },
        )

        assertEquals(realmTabId, target)
    }

    @Test
    fun aDuplicatedTabOfTheSameAddressKeepsItsOwnUuid() {
        val copyId = "0f4b8a3e-2c6d-4f1a-9b7e-1d8c5a2e6f30"
        val target = RealmTabTargetPolicy.targetTabId(
            active = guestTab(copyId, realm = realmName),
            realmName = realmName,
            address = address,
            existingTabId = realmTabId,
            freshTabId = { "fresh-tab" },
        )

        assertEquals(copyId, target)
    }

    @Test
    fun navigatingFromAnotherPageReusesTheRealmsTab() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = guestTab("web-tab", tabAddress = "https://example.com/page"),
            realmName = realmName,
            address = address,
            existingTabId = realmTabId,
            freshTabId = { "fresh-tab" },
        )

        assertEquals(realmTabId, target)
        assertFalse(target == "web-tab")
    }

    @Test
    fun navigatingToANewRealmAllocatesAFreshUuid() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = guestTab("web-tab", tabAddress = "https://example.com/page"),
            realmName = realmName,
            address = address,
            existingTabId = null,
            freshTabId = { "fresh-tab" },
        )

        assertEquals("fresh-tab", target)
    }

    @Test
    fun aHistoryRestoreKeepsTheTabItStartedFrom() {
        val target = RealmTabTargetPolicy.targetTabId(
            active = guestTab("web-tab", tabAddress = "https://example.com/page"),
            realmName = realmName,
            address = address,
            restoreTabId = "web-tab",
            existingTabId = realmTabId,
            freshTabId = { "fresh-tab" },
        )

        assertEquals("web-tab", target)
    }

    @Test
    fun legacyCanonicalRealmIdsAreRecognizedForMigration() {
        assertTrue(isLegacyRealmTabId(realmName))
        assertFalse(isLegacyRealmTabId(realmTabId))
        assertFalse(isLegacyRealmTabId("web:3e0c0b6a-7ac4-4b1d-8f0a-2c9b1a6d4e57"))
        assertFalse(isLegacyRealmTabId(SystemPage.ActrDiscovery.tabId))
    }
}
