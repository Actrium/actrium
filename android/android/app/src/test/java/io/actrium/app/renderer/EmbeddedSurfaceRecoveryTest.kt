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
        override var reconfigureScheduled = false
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
            settleDelayMs = SETTLE_DELAY_MS,
        )
    }

    @Test
    fun recoversAfterRecreationWithoutFurtherCallbacks() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.onSurfaceRecreated("tab")
        assertEquals(1, fixture.scheduler.pendingTasks())

        fixture.scheduler.advanceBy(SETTLE_DELAY_MS - 1)
        assertTrue(surface.relayouts.isEmpty())

        // No viewport change, no Guest update: the bounded wait alone recovers.
        fixture.scheduler.advanceBy(1)
        assertEquals(listOf(1080 to 2399, 1080 to 2400), surface.relayouts)
        assertEquals(1, surface.requestLayouts)
        assertFalse(surface.needsReconfigure)
        assertFalse(surface.reconfigureScheduled)
    }

    @Test
    fun continuousViewportChangesDoNotPostponeRecovery() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.onSurfaceRecreated("tab")
        repeat(5) {
            fixture.scheduler.advanceBy(20)
            fixture.recovery.onViewportChanged("tab", surface, 1080, 2400)
            assertEquals(1, fixture.scheduler.pendingTasks())
        }
        fixture.scheduler.advanceBy(SETTLE_DELAY_MS)

        assertTrue(surface.relayouts.contains(1080 to 2399))
        assertEquals(1080 to 2400, surface.relayouts.last())
        assertEquals(1, surface.requestLayouts)
        assertFalse(surface.needsReconfigure)
    }

    @Test
    fun viewportChangeWithoutRecreationDoesNotRecover() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.onViewportChanged("tab", surface, 1000, 2000)
        fixture.scheduler.advanceBy(SETTLE_DELAY_MS * 10)

        assertEquals(listOf(1000 to 2000), surface.relayouts)
        assertEquals(0, surface.requestLayouts)
    }

    @Test
    fun waitsForValidDimensionsBeforeScheduling() {
        val fixture = Fixture()
        val surface = FakeSurface(width = 0, height = 0)
        fixture.surfaces["tab"] = surface

        fixture.recovery.onSurfaceRecreated("tab")
        fixture.scheduler.advanceBy(SETTLE_DELAY_MS * 10)
        assertEquals(0, fixture.scheduler.pendingTasks())
        assertTrue(surface.relayouts.isEmpty())

        fixture.recovery.onViewportChanged("tab", surface, 1080, 2400)
        fixture.scheduler.advanceBy(SETTLE_DELAY_MS)

        assertEquals(listOf(1080 to 2400, 1080 to 2399, 1080 to 2400), surface.relayouts)
        assertFalse(surface.needsReconfigure)
    }

    @Test
    fun newerViewportSupersedesTheRestore() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.onSurfaceRecreated("tab")
        fixture.scheduler.advanceBy(SETTLE_DELAY_MS - 1)
        fixture.scheduler.runNext()
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        // The keyboard opened between the two relayouts.
        fixture.recovery.onViewportChanged("tab", surface, 1080, 1479)
        assertEquals(listOf(1080 to 2399, 1080 to 1479), surface.relayouts)

        // The posted restore must not overwrite the newer layout.
        fixture.scheduler.advanceBy(0)
        assertEquals(listOf(1080 to 2399, 1080 to 1479), surface.relayouts)
        assertEquals(0, surface.requestLayouts)
    }

    @Test
    fun closedTabSkipsTheRestore() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.onSurfaceRecreated("tab")
        fixture.scheduler.advanceBy(SETTLE_DELAY_MS - 1)
        fixture.scheduler.runNext()
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        fixture.surfaces.remove("tab")
        fixture.scheduler.advanceBy(0)

        assertEquals(listOf(1080 to 2399), surface.relayouts)
        assertEquals(0, surface.requestLayouts)
    }

    @Test
    fun replacedTabSkipsTheRestore() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.onSurfaceRecreated("tab")
        fixture.scheduler.advanceBy(SETTLE_DELAY_MS - 1)
        fixture.scheduler.runNext()
        assertEquals(listOf(1080 to 2399), surface.relayouts)

        val replacement = FakeSurface()
        fixture.surfaces["tab"] = replacement
        fixture.scheduler.advanceBy(0)

        assertEquals(listOf(1080 to 2399), surface.relayouts)
        assertTrue(replacement.relayouts.isEmpty())
        assertEquals(0, surface.requestLayouts)
    }

    @Test
    fun closedBeforeTheScheduledRunSkipsRecovery() {
        val fixture = Fixture()
        val surface = FakeSurface()
        fixture.surfaces["tab"] = surface

        fixture.recovery.onSurfaceRecreated("tab")
        fixture.surfaces.remove("tab")
        fixture.scheduler.advanceBy(SETTLE_DELAY_MS)

        assertTrue(surface.relayouts.isEmpty())
        assertEquals(0, surface.requestLayouts)
    }

    companion object {
        private const val SETTLE_DELAY_MS = 150L
    }
}
