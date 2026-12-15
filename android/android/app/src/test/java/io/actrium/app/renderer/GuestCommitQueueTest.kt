package io.actrium.app.renderer

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.util.concurrent.CountDownLatch

class GuestCommitQueueTest {

    private val key = PackageKey("tab-1", "attachment-1")

    private class FakeClock(var now: Long = 1_000L)

    /** Deterministic stand-in for the renderer main looper. */
    private class ManualMainThread {
        private val tasks = ArrayDeque<() -> Unit>()

        /** The Host's wait expires while the queued work is still stuck. */
        var timeout = false

        /** Runs as the Host's wait expires, before the queued work. */
        var onTimeout: () -> Unit = {}

        fun post(block: () -> Unit) {
            tasks += block
        }

        fun await(latch: CountDownLatch, timeoutMs: Long): Boolean {
            if (timeout) {
                onTimeout()
                return false
            }
            release()
            return latch.count == 0L
        }

        fun release() {
            while (tasks.isNotEmpty()) tasks.removeFirst().invoke()
        }
    }

    private class Fixture {
        val clock = FakeClock()
        val main = ManualMainThread()
        val staged = mutableMapOf<PackageKey, String>()
        val queue = GuestCommitQueue(
            post = main::post,
            isMainThread = { false },
            now = { clock.now },
            await = main::await,
            deadlineMs = GuestCommitQueue.COMMIT_DEADLINE_MS,
        )
    }

    @Test
    fun `commit applies while the host is still waiting`() {
        val fixture = Fixture()
        fixture.staged[key] = "guest-bundle"

        val result = fixture.queue.commit(key) { attempt ->
            assertTrue(attempt.isLive())
            fixture.staged.remove(key)
            null
        }

        assertNull(result)
        assertFalse(fixture.staged.containsKey(key))
    }

    @Test
    fun `commit released after the host deadline never consumes the stage`() {
        val fixture = Fixture()
        fixture.staged[key] = "guest-bundle"
        fixture.main.timeout = true

        try {
            fixture.queue.commit(key) {
                fixture.staged.remove(key)
                null
            }
            fail("the Host wait should time out")
        } catch (_: IllegalStateException) {
            // The Host enters its failure path.
        }

        fixture.clock.now += GuestCommitQueue.COMMIT_DEADLINE_MS
        fixture.main.release()

        assertEquals("guest-bundle", fixture.staged[key])
    }

    @Test
    fun `attachment discarded while its commit is queued never applies`() {
        val fixture = Fixture()
        fixture.staged[key] = "guest-bundle"
        fixture.main.timeout = true
        // The Host supersedes the attachment while the renderer main queue
        // is still stuck: the discard reaches the renderer before the commit.
        fixture.main.onTimeout = { fixture.queue.discard(key) }
        var applied = false

        try {
            fixture.queue.commit(key) {
                applied = true
                null
            }
            fail("the Host wait should time out")
        } catch (_: IllegalStateException) {
            // The Host enters its failure path.
        }

        fixture.main.release()

        assertFalse(applied)
        assertEquals("guest-bundle", fixture.staged[key])
    }

    @Test
    fun `attempt abandoned while the replacement root starts is not live`() {
        val clock = FakeClock()
        val attempt = GuestCommitAttempt({ clock.now }, clock.now + GuestCommitQueue.COMMIT_DEADLINE_MS)
        assertTrue(attempt.claim())

        // The slow root start outlives the Host deadline and its failure
        // path discards the attachment before the swap.
        attempt.abandon()

        assertFalse(attempt.isLive())
    }

    @Test
    fun `attempt released after the deadline cannot be claimed`() {
        val clock = FakeClock()
        val attempt = GuestCommitAttempt({ clock.now }, clock.now + GuestCommitQueue.COMMIT_DEADLINE_MS)

        clock.now += GuestCommitQueue.COMMIT_DEADLINE_MS

        assertFalse(attempt.claim())
        assertFalse(attempt.isLive())
    }

    @Test
    fun `main thread caller applies without posting`() {
        val queue = GuestCommitQueue(
            post = { fail("a main thread commit must not post") },
            isMainThread = { true },
            now = { 1_000L },
            deadlineMs = GuestCommitQueue.COMMIT_DEADLINE_MS,
        )

        assertEquals("applied", queue.commit(key) { "applied" })
    }
}
