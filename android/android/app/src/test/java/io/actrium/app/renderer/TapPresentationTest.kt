package io.actrium.app.renderer

import org.junit.Assert.assertEquals
import org.junit.Test

class TapPresentationTest {
    @Test
    fun aTapPresentsOnlyAfterItsCommitWindow() {
        val scheduler = Scheduler()
        val presented = mutableListOf<String>()
        val presentation = presentation(scheduler, presented)

        presentation.request("tab")

        scheduler.advanceTo(TapPresentation.DEFAULT_DELAY_MS - 1)
        assertEquals(emptyList<String>(), presented)
        scheduler.advanceTo(TapPresentation.DEFAULT_DELAY_MS)
        assertEquals(listOf("tab"), presented)
    }

    @Test
    fun aLaterTapSlidesTheDeadlineToPresentItsOwnCommit() {
        val scheduler = Scheduler()
        val presented = mutableListOf<String>()
        val presentation = presentation(scheduler, presented)

        presentation.request("tab")
        scheduler.advanceTo(TapPresentation.DEFAULT_DELAY_MS - 10)
        presentation.request("tab")

        scheduler.advanceTo(TapPresentation.DEFAULT_DELAY_MS)
        assertEquals("the first deadline must not present before the second commit", emptyList<String>(), presented)
        scheduler.advanceTo(TapPresentation.DEFAULT_DELAY_MS * 2 - 10)
        assertEquals(listOf("tab"), presented)
    }

    @Test
    fun aReleasedTabCancelsItsPendingPresentation() {
        val scheduler = Scheduler()
        val presented = mutableListOf<String>()
        val presentation = presentation(scheduler, presented)

        presentation.request("tab")
        presentation.release("tab")
        scheduler.advanceTo(TapPresentation.DEFAULT_DELAY_MS * 4)

        assertEquals(emptyList<String>(), presented)
    }

    @Test
    fun tabsDebounceIndependently() {
        val scheduler = Scheduler()
        val presented = mutableListOf<String>()
        val presentation = presentation(scheduler, presented)

        presentation.request("first")
        scheduler.advanceTo(100)
        presentation.request("second")

        scheduler.advanceTo(TapPresentation.DEFAULT_DELAY_MS)
        assertEquals(listOf("first"), presented)
        scheduler.advanceTo(TapPresentation.DEFAULT_DELAY_MS + 100)
        assertEquals(listOf("first", "second"), presented)
    }

    private fun presentation(scheduler: Scheduler, presented: MutableList<String>) =
        TapPresentation(
            postDelayed = scheduler::postDelayed,
            removeCallbacks = scheduler::removeCallbacks,
            present = { tabId -> presented += tabId },
        )

    private class Scheduler {
        private data class Task(val id: Int, val dueMs: Long, val call: Runnable)

        private val tasks = mutableListOf<Task>()
        private var nextId = 0
        private var nowMs = 0L

        fun postDelayed(call: Runnable, delayMs: Long) {
            tasks += Task(nextId++, nowMs + delayMs, call)
        }

        fun removeCallbacks(call: Runnable) {
            tasks.removeAll { it.call === call }
        }

        fun advanceTo(timeMs: Long) {
            nowMs = timeMs
            while (true) {
                val due = tasks.filter { it.dueMs <= nowMs }.minByOrNull { it.dueMs } ?: return
                tasks.remove(due)
                due.call.run()
            }
        }
    }
}
