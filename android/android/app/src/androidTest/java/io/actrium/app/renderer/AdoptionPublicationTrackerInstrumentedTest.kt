package io.actrium.app.renderer

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class AdoptionPublicationTrackerInstrumentedTest {
    @Test
    fun reverseAcknowledgmentsCannotRestoreOlderSameTabOwner() {
        val tracker = AdoptionPublicationTracker()
        val firstRefresh = tracker.next()
        val secondRefresh = tracker.next()

        // The renderer processes the swaps in order, but the second callback
        // node reaches the Host first and publishes its owner.
        assertTrue(tracker.shouldPublish(secondRefresh))
        tracker.markPublished(secondRefresh)

        // The late first success may finish its attach, but cannot overwrite
        // the second refresh's revision or sessions.
        assertFalse(tracker.shouldPublish(firstRefresh))
        assertTrue(tracker.shouldPublish(secondRefresh))
    }
}
