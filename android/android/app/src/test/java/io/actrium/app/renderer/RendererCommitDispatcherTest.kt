package io.actrium.app.renderer

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

class RendererCommitDispatcherTest {

    private val tabId = "tab-1"

    @Test
    fun `a wedged commit does not block another slot`() {
        val dispatcher = RendererCommitDispatcher()
        try {
            val wedged = CountDownLatch(1)
            val releaseWedged = CountDownLatch(1)
            val otherSlot = CountDownLatch(1)

            // Slot A's commit claimed its swap and is still inside the
            // renderer's view-hierarchy work.
            assertTrue(
                dispatcher.dispatch("tab-a") {
                    wedged.countDown()
                    releaseWedged.await(5, TimeUnit.SECONDS)
                },
            )
            assertTrue(wedged.await(5, TimeUnit.SECONDS))

            // Slot B must still be able to run its own commit work instead of
            // queueing behind the wedged slot on a shared executor.
            assertTrue(dispatcher.dispatch("tab-b") { otherSlot.countDown() })
            assertTrue(
                "a wedged commit must not block another slot",
                otherSlot.await(5, TimeUnit.SECONDS),
            )

            releaseWedged.countDown()
        } finally {
            dispatcher.close()
        }
    }

    @Test
    fun `an older refresh cannot replace the newer root`() {
        val dispatcher = RendererCommitDispatcher()
        try {
            val olderStarted = CountDownLatch(1)
            val releaseOlder = CountDownLatch(1)
            val newerPublished = CountDownLatch(1)
            val displayed = AtomicReference<String?>()
            val registered = AtomicReference<String?>()

            // Refresh A's worker is paused before its Binder call.
            assertTrue(
                dispatcher.dispatch(tabId) {
                    olderStarted.countDown()
                    releaseOlder.await(5, TimeUnit.SECONDS)
                    displayed.set("A")
                },
            )
            assertTrue(olderStarted.await(5, TimeUnit.SECONDS))

            // Refresh B for the same tab must wait for A instead of
            // overtaking it; when it runs it publishes the displayed root
            // and the Host registration.
            assertTrue(
                dispatcher.dispatch(tabId) {
                    displayed.set("B")
                    registered.set("B")
                    newerPublished.countDown()
                },
            )
            assertFalse(
                "a newer refresh must not reach the renderer before the older commit",
                newerPublished.await(300, TimeUnit.MILLISECONDS),
            )
            assertNull(registered.get())

            releaseOlder.countDown()
            assertTrue(newerPublished.await(5, TimeUnit.SECONDS))

            // B is the last swap and owns the Host registration, so A can
            // never leave the screen on an older root.
            assertEquals("B", displayed.get())
            assertEquals("B", registered.get())
        } finally {
            dispatcher.close()
        }
    }

    @Test
    fun `dispatch is rejected after shutdown`() {
        val dispatcher = RendererCommitDispatcher()
        dispatcher.close()

        assertFalse(dispatcher.dispatch(tabId) { })
    }
}
