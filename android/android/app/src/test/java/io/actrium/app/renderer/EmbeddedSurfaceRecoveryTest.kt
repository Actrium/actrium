package io.actrium.app.renderer

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EmbeddedSurfaceRecoveryTest {

    private class FakeSurface(
        override var width: Int = 1080,
        override var height: Int = 2400,
    ) : ReconfigurableSurface {
        override var needsReconfigure = false
        override var deadlineScheduled = false
        override var recoveryGeneration = 0
        val relayouts = mutableListOf<Pair<Int, Int>>()
        var requestLayouts = 0

        override fun relayout(width: Int, height: Int) {
            relayouts += width to height
        }

        override fun requestLayout() {
            requestLayouts += 1
        }
    }

    /** Deterministic stand-in for the renderer's main Handler. */
    private class FakeScheduler {
        private data class Task(val due: Long, val sequence: Long, val block: () -> Unit)

        private val tasks = mutableListOf<Task>()
        private var sequence = 0L
        var now = 0L
            private set

        fun post(block: () -> Unit) = enqueue(0L, block)

        fun postDelayed(block: () -> Unit, delayMs: Long) = enqueue(delayMs, block)

        private fun enqueue(delayMs: Long, block: () -> Unit) {
            tasks += Task(now + delayMs, sequence++, block)
        }

        /** Runs every task due within [millis], in due order. */
        fun advanceBy(millis: Long) {
            val target = now + millis
            while (true) {
                val next = tasks.filter { it.due <= target }
                    .minWithOrNull(compareBy({ it.due }, { it.sequence })) ?: break
                tasks.remove(next)
                now = next.due
                next.block()
            }
            now = target
        }

        /** Runs the earliest pending task and advances to its due time. */
        fun runNext() {
            val next = tasks.minWithOrNull(compareBy({ it.due }, { it.sequence })) ?: return
            tasks.remove(next)
            now = maxOf(now, next.due)
            next.block()
        }

        fun pendingTasks() = tasks.size
    }

    private class Fixture {
        val scheduler = FakeScheduler()
        val surfaces = mutableMapOf<String, FakeSurface>()
        val recovery = EmbeddedSurfaceRecovery(
            post = scheduler::post,
            postDelayed = scheduler::postDelayed,
            currentTab = { surfaces[it] },
            deadlineMs = DEADLINE_MS,
        )
    }

    @Test
    fun markArmsBoundedFallbackThatRecoversWithoutGuestUpdates() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        assertEquals(1, fixture.scheduler.pendingTasks())

        fixture.scheduler.advanceBy(DEADLINE_MS - 1)
        assertTrue(surface.relayouts.isEmpty())

        fixture.scheduler.advanceBy(1)
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        // The restore lands after the shrunk traversal commits.
        fixture.scheduler.advanceBy(100)
        assertEquals(listOf(1080 to 2399, 1080 to 2400), surface.relayouts)
        assertEquals(1, surface.requestLayouts)
        assertFalse(surface.needsReconfigure)
        assertFalse(surface.deadlineScheduled)
    }

    @Test
    fun settleRequestRecoversImmediately() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        fixture.recovery.requestReconfigure("tab")
        fixture.scheduler.advanceBy(0)
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        // The restore lands after the shrunk traversal commits.
        fixture.scheduler.advanceBy(100)
        assertEquals(listOf(1080 to 2399, 1080 to 2400), surface.relayouts)
        assertFalse(surface.needsReconfigure)

        // The armed fallback later no-ops because the flag is already consumed.
        fixture.scheduler.advanceBy(DEADLINE_MS * 2)
        assertEquals(2, surface.relayouts.size)
    }

    @Test
    fun settleRequestWithoutMarkIsNoOp() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.requestReconfigure("tab")
        fixture.scheduler.advanceBy(0)

        assertTrue(surface.relayouts.isEmpty())
    }

    @Test
    fun forceFramePresentsWithoutAnyRecoveryMark() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.forceFrame("tab")
        fixture.scheduler.advanceBy(0)
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        // The restore lands after the shrunk traversal commits.
        fixture.scheduler.advanceBy(100)
        assertEquals(listOf(1080 to 2399, 1080 to 2400), surface.relayouts)
        assertEquals(1, surface.requestLayouts)
        // A repaint is not a recovery: no flags change.
        assertFalse(surface.needsReconfigure)
        assertFalse(surface.deadlineScheduled)
    }

    @Test
    fun forceFrameDoesNotConsumeAPendingRecovery() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        fixture.recovery.forceFrame("tab")
        fixture.scheduler.advanceBy(0)
        assertEquals(listOf(1080 to 2399), surface.relayouts)
        assertTrue(surface.needsReconfigure)
        assertTrue(surface.deadlineScheduled)
    }

    @Test
    fun queuedForceFrameSkipsAfterANewerRecoveryIsMarked() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.forceFrame("tab")
        fixture.recovery.markNeedsReconfigure("tab")
        fixture.scheduler.advanceBy(0)

        assertTrue(surface.relayouts.isEmpty())
        assertTrue(surface.needsReconfigure)
    }

    @Test
    fun forceFrameSkipsWhenTabWasReplaced() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.forceFrame("tab")
        val replacement = FakeSurface()
        fixture.surfaces["tab"] = replacement
        fixture.scheduler.advanceBy(0)

        assertTrue(surface.relayouts.isEmpty())
        assertTrue(replacement.relayouts.isEmpty())
    }

    @Test
    fun forceFrameWaitsForValidDimensions() {
        val fixture = Fixture()
        val surface = FakeSurface(width = 0, height = 0)
        fixture.surfaces["tab"] = surface

        fixture.recovery.forceFrame("tab")
        fixture.scheduler.advanceBy(0)
        assertTrue(surface.relayouts.isEmpty())

        fixture.scheduler.advanceBy(100)
        assertTrue(surface.relayouts.isEmpty())
        assertEquals(0, surface.requestLayouts)
    }

    @Test
    fun repeatedMarkArmsAFallbackForEachRecovery() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        fixture.recovery.markNeedsReconfigure("tab")
        assertEquals(2, fixture.scheduler.pendingTasks())

        // Only the latest generation recovers; the stale one is dropped.
        fixture.scheduler.advanceBy(DEADLINE_MS)
        assertEquals(1, surface.relayouts.size)

        // The restore lands after the shrunk traversal commits.
        fixture.scheduler.advanceBy(100)
        assertEquals(2, surface.relayouts.size)
        assertFalse(surface.needsReconfigure)
    }

    @Test
    fun staleFallbackDoesNotConsumeANewerRecovery() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        // First recreation, recovered immediately via the settle path.
        fixture.recovery.markNeedsReconfigure("tab")
        fixture.recovery.requestReconfigure("tab")
        fixture.scheduler.advanceBy(0)
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        // A second recreation before the first deadline fires.
        fixture.scheduler.advanceBy(50)
        fixture.recovery.markNeedsReconfigure("tab")
        assertTrue(surface.needsReconfigure)

        // The first (stale) deadline and the settle restore both land: the
        // stale deadline must not consume the second recovery, and the
        // restore completes the first dance.
        fixture.scheduler.advanceBy(50)
        assertEquals(listOf(1080 to 2399, 1080 to 2400), surface.relayouts)
        assertTrue(surface.needsReconfigure)

        // The second recovery runs on its own deadline.
        fixture.scheduler.advanceBy(DEADLINE_MS)
        assertEquals(listOf(1080 to 2399, 1080 to 2400, 1080 to 2399), surface.relayouts)
        fixture.scheduler.advanceBy(100)
        assertEquals(listOf(1080 to 2399, 1080 to 2400, 1080 to 2399, 1080 to 2400), surface.relayouts)
        assertFalse(surface.needsReconfigure)
    }

    @Test
    fun queuedRequestDoesNotRecoverAReplacementSurface() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        // Mark and queue a settle request against the original surface.
        fixture.recovery.markNeedsReconfigure("tab")
        fixture.recovery.requestReconfigure("tab")

        // Replace the surface and mark the replacement before the request runs.
        val replacement = FakeSurface()
        fixture.surfaces["tab"] = replacement
        fixture.recovery.markNeedsReconfigure("tab")

        // The queued request captured the original surface; it must not recover
        // the replacement.
        fixture.scheduler.advanceBy(0)
        assertTrue(replacement.relayouts.isEmpty())
        assertTrue(replacement.needsReconfigure)
    }

    @Test
    fun queuedRequestDoesNotConsumeANewerRecreationOnTheSameSurface() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        // First recreation; queue a settle request (captures generation 1).
        fixture.recovery.markNeedsReconfigure("tab")
        fixture.recovery.requestReconfigure("tab")

        // A second recreation on the same surface before the request runs.
        fixture.recovery.markNeedsReconfigure("tab")

        // The queued request captured generation 1 and must not recover
        // generation 2.
        fixture.scheduler.advanceBy(0)
        assertTrue(surface.relayouts.isEmpty())
        assertTrue(surface.needsReconfigure)

        // The second recovery runs once on its own deadline.
        fixture.scheduler.advanceBy(DEADLINE_MS)
        assertEquals(listOf(1080 to 2399), surface.relayouts)
        fixture.scheduler.advanceBy(100)
        assertEquals(listOf(1080 to 2399, 1080 to 2400), surface.relayouts)
        assertFalse(surface.needsReconfigure)
    }

    @Test
    fun continuousViewportChangesDoNotPostponeFallback() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        repeat(5) {
            fixture.scheduler.advanceBy(10)
            fixture.recovery.onViewportChanged("tab", surface, 1080, 2400)
            assertEquals(1, fixture.scheduler.pendingTasks())
        }
        fixture.scheduler.advanceBy(DEADLINE_MS)
        fixture.scheduler.advanceBy(100)

        assertTrue(surface.relayouts.contains(1080 to 2399))
        assertEquals(1080 to 2400, surface.relayouts.last())
        assertEquals(1, surface.requestLayouts)
        assertFalse(surface.needsReconfigure)
    }

    @Test
    fun viewportChangeWithoutMarkDoesNotRecover() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.onViewportChanged("tab", surface, 1000, 2000)
        fixture.scheduler.advanceBy(DEADLINE_MS * 10)

        assertEquals(listOf(1000 to 2000), surface.relayouts)
        assertEquals(0, surface.requestLayouts)
    }

    @Test
    fun waitsForValidDimensionsBeforeRecovering() {
        val fixture = Fixture()
        val surface = FakeSurface(width = 0, height = 0)
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        fixture.scheduler.advanceBy(DEADLINE_MS)
        assertTrue(surface.relayouts.isEmpty())
        assertTrue(surface.needsReconfigure)

        // The viewport supplies valid dimensions and re-arms the fallback.
        fixture.recovery.onViewportChanged("tab", surface, 1080, 2400)
        fixture.scheduler.advanceBy(DEADLINE_MS)
        assertEquals(listOf(1080 to 2400, 1080 to 2399), surface.relayouts)
        fixture.scheduler.advanceBy(100)

        assertEquals(listOf(1080 to 2400, 1080 to 2399, 1080 to 2400), surface.relayouts)
        assertFalse(surface.needsReconfigure)
    }

    @Test
    fun newerViewportSupersedesTheRestore() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        fixture.scheduler.advanceBy(DEADLINE_MS - 1)
        fixture.scheduler.runNext()
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        // The keyboard opened between the two relayouts.
        fixture.recovery.onViewportChanged("tab", surface, 1080, 1479)
        assertEquals(listOf(1080 to 2399, 1080 to 1479), surface.relayouts)

        // The posted restore must not overwrite the newer layout.
        fixture.scheduler.advanceBy(100)
        assertEquals(listOf(1080 to 2399, 1080 to 1479), surface.relayouts)
        assertEquals(0, surface.requestLayouts)
    }

    @Test
    fun closedTabSkipsTheRestore() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        fixture.scheduler.advanceBy(DEADLINE_MS - 1)
        fixture.scheduler.runNext()
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        fixture.surfaces.remove("tab")
        fixture.scheduler.advanceBy(100)

        assertEquals(listOf(1080 to 2399), surface.relayouts)
        assertEquals(0, surface.requestLayouts)
    }

    @Test
    fun replacedTabSkipsTheRestore() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        fixture.scheduler.advanceBy(DEADLINE_MS - 1)
        fixture.scheduler.runNext()
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        val replacement = FakeSurface()
        fixture.surfaces["tab"] = replacement
        fixture.scheduler.advanceBy(100)

        assertEquals(listOf(1080 to 2399), surface.relayouts)
        assertTrue(replacement.relayouts.isEmpty())
        assertEquals(0, surface.requestLayouts)
    }

    @Test
    fun closedBeforeTheScheduledRunSkipsRecovery() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.markNeedsReconfigure("tab")
        fixture.surfaces.remove("tab")
        fixture.scheduler.advanceBy(DEADLINE_MS)

        assertTrue(surface.relayouts.isEmpty())
        assertEquals(0, surface.requestLayouts)
    }

    companion object {
        private const val DEADLINE_MS = 100L
    }
}
