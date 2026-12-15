package io.actrium.app.renderer

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

class GuestCommitQueueTest {

    private val key = PackageKey("tab-1", "attachment-1")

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
        val main = ManualMainThread()
        val staged = mutableMapOf<PackageKey, String>()
        val queue = GuestCommitQueue(
            post = main::post,
            isMainThread = { false },
            await = main::await,
            deadlineMs = GuestCommitQueue.COMMIT_DEADLINE_MS,
        )
    }

    @Test
    fun `commit applies while the host is still waiting`() {
        val fixture = Fixture()
        fixture.staged[key] = "guest-bundle"

        val result = fixture.queue.commit(key) { attempt ->
            assertTrue(attempt.claim())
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
    fun `claimed commit reports its actual outcome after the deadline`() {
        val claimed = CountDownLatch(1)
        val releaseSwap = CountDownLatch(1)
        val queue = GuestCommitQueue(
            post = { task -> Thread(task, "renderer-main").apply { isDaemon = true }.start() },
            isMainThread = { false },
            await = { _, _ ->
                // The Host deadline expires after the commit claimed the swap
                // but before the swap completed.
                assertTrue(claimed.await(5, TimeUnit.SECONDS))
                false
            },
            deadlineMs = GuestCommitQueue.COMMIT_DEADLINE_MS,
        )
        val outcome = AtomicReference<String?>()
        val failure = AtomicReference<Throwable>()
        val waiter = Thread {
            try {
                outcome.set(
                    queue.commit(key) { attempt ->
                        assertTrue(attempt.claim())
                        claimed.countDown()
                        releaseSwap.await(5, TimeUnit.SECONDS)
                        "swapped"
                    },
                )
            } catch (t: Throwable) {
                failure.set(t)
            }
        }.apply { start() }

        assertTrue(claimed.await(5, TimeUnit.SECONDS))
        // The waiter must not report a timeout while the claimed swap is
        // still running; it blocks for the commit's actual outcome.
        assertTrue(waiter.isAlive)
        releaseSwap.countDown()
        waiter.join(5_000)

        assertFalse(waiter.isAlive)
        assertNull(failure.get())
        assertEquals("swapped", outcome.get())
    }

    @Test
    fun `claim and cancel are mutually exclusive`() {
        val claimed = GuestCommitAttempt()
        assertTrue(claimed.claim())
        assertFalse(claimed.cancel())

        val cancelled = GuestCommitAttempt()
        assertTrue(cancelled.cancel())
        assertFalse(cancelled.claim())
        assertTrue(cancelled.cancel())
    }

    @Test
    fun `main thread caller applies without posting`() {
        val queue = GuestCommitQueue(
            post = { fail("a main thread commit must not post") },
            isMainThread = { true },
            deadlineMs = GuestCommitQueue.COMMIT_DEADLINE_MS,
        )

        assertEquals("applied", queue.commit(key) { "applied" })
    }
}
