package io.actrium.app.renderer

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RendererGuestHolderTest {

    private val tabId = "tab-1"
    private val keyA = PackageKey(tabId, "attachment-a")
    private val keyB = PackageKey(tabId, "attachment-b")

    @After
    fun clearTab() {
        RendererGuestHolder.remove(tabId)
    }

    @Test
    fun `candidate reads its own package while the tab keeps the displayed one`() {
        RendererGuestHolder.stageCandidate(keyA, "code-a", "profile-a")
        RendererGuestHolder.promoteCandidate(keyA)

        RendererGuestHolder.stageCandidate(keyB, "code-b", "profile-b")

        // The starting B root reads B; the live tab keeps serving A.
        assertEquals("code-b", RendererGuestHolder.guestPackage(tabId, keyB.attachmentId)?.code)
        assertEquals("profile-b", RendererGuestHolder.guestPackage(tabId, keyB.attachmentId)?.profileJson)
        assertEquals("code-a", RendererGuestHolder.guestPackage(tabId, keyA.attachmentId)?.code)
        assertEquals("code-a", RendererGuestHolder.guestPackage(tabId, null)?.code)
    }

    @Test
    fun `candidate abandoned during startup leaves every reader on the displayed package`() {
        RendererGuestHolder.stageCandidate(keyA, "code-a", "profile-a")
        RendererGuestHolder.promoteCandidate(keyA)

        RendererGuestHolder.stageCandidate(keyB, "code-b", "profile-b")
        // The Host times out while the B root is starting and discards it.
        RendererGuestHolder.discardCandidate(keyB)

        assertEquals("code-a", RendererGuestHolder.guestPackage(tabId, keyA.attachmentId)?.code)
        assertEquals("code-a", RendererGuestHolder.guestPackage(tabId, keyB.attachmentId)?.code)
        assertEquals("code-a", RendererGuestHolder.guestPackage(tabId, null)?.code)
        assertEquals("profile-a", RendererGuestHolder.guestPackage(tabId, keyB.attachmentId)?.profileJson)
    }

    @Test
    fun `promoted candidate becomes the displayed package`() {
        RendererGuestHolder.stageCandidate(keyA, "code-a", "profile-a")
        RendererGuestHolder.promoteCandidate(keyA)

        RendererGuestHolder.stageCandidate(keyB, "code-b", "profile-b")
        RendererGuestHolder.promoteCandidate(keyB)

        assertEquals("code-b", RendererGuestHolder.guestPackage(tabId, keyB.attachmentId)?.code)
        assertEquals("code-b", RendererGuestHolder.guestPackage(tabId, null)?.code)
    }

    @Test
    fun `removing a tab drops both displayed and candidate packages`() {
        RendererGuestHolder.stageCandidate(keyA, "code-a", "profile-a")
        RendererGuestHolder.promoteCandidate(keyA)
        RendererGuestHolder.stageCandidate(keyB, "code-b", "profile-b")

        RendererGuestHolder.remove(tabId)

        assertNull(RendererGuestHolder.guestPackage(tabId, keyA.attachmentId))
        assertNull(RendererGuestHolder.guestPackage(tabId, keyB.attachmentId))
    }
}
