package io.actrium.app.renderer

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class RendererCommitDispatcherTest {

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
                dispatcher.dispatch {
                    wedged.countDown()
                    releaseWedged.await(5, TimeUnit.SECONDS)
                },
            )
            assertTrue(wedged.await(5, TimeUnit.SECONDS))

            // Slot B must still be able to run its own commit work instead of
            // queueing behind the wedged slot on a shared executor.
            assertTrue(dispatcher.dispatch { otherSlot.countDown() })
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
    fun `dispatch is rejected after shutdown`() {
        val dispatcher = RendererCommitDispatcher()
        dispatcher.close()

        assertFalse(dispatcher.dispatch { })
    }
}
