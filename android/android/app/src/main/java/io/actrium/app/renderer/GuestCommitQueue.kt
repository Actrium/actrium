package io.actrium.app.renderer

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

/** Identifies one Host attachment attempt of a tab's staged Guest package. */
internal data class PackageKey(val tabId: String, val attachmentId: String)

/**
 * One Host `commitPackage` attempt, fenced against the Host's wait deadline.
 *
 * The Host blocks on the binder call only until [deadlineUptimeMs]; after
 * that it enters its failure path and discards the attachment, but the
 * runnable already posted to the renderer main thread still runs later.
 * [GuestCommitQueue] claims the attempt before invoking the commit, and the
 * commit re-checks [isLive] immediately before replacing the mounted Guest,
 * so an expired or discarded attempt leaves the previous Guest running and
 * never reports success.
 */
internal class GuestCommitAttempt(
    private val now: () -> Long,
    private val deadlineUptimeMs: Long,
) {
    @Volatile
    private var abandoned = false

    /** Claims the attempt immediately before consuming the stage. */
    fun claim(): Boolean {
        if (abandoned || now() >= deadlineUptimeMs) {
            abandoned = true
            return false
        }
        return true
    }

    /** The Host timed out or discarded this attachment. */
    fun abandon() {
        abandoned = true
    }

    /** Re-checked immediately before mutating the mounted Guest. */
    fun isLive(): Boolean = !abandoned && now() < deadlineUptimeMs
}

/**
 * Runs the Host's `commitPackage` work on the renderer main thread.
 *
 * The Host waits on a latch only until [deadlineMs]; a renderer main thread
 * that is still busy past that makes the binder call fail, and the Host
 * discards the attachment. [commit] abandons the attempt at that point, so
 * the runnable that the main thread eventually releases applies nothing: the
 * staged package is left for the discard, and the mounted Guest is neither
 * unmounted nor replaced. [discard] closes the same race for a superseded
 * attachment whose commit is still queued.
 */
internal class GuestCommitQueue(
    private val post: (() -> Unit) -> Unit,
    private val isMainThread: () -> Boolean,
    private val now: () -> Long,
    private val await: (CountDownLatch, Long) -> Boolean = { latch, timeoutMs ->
        latch.await(timeoutMs, TimeUnit.MILLISECONDS)
    },
    private val deadlineMs: Long = COMMIT_DEADLINE_MS,
) {
    private val pending = ConcurrentHashMap<PackageKey, GuestCommitAttempt>()

    /** Runs [apply] on the renderer main thread and returns its result (null
     *  on success). Throws when the main thread did not answer before the
     *  deadline; the attempt is abandoned before the Host's failure path. */
    fun commit(key: PackageKey, apply: (GuestCommitAttempt) -> String?): String? {
        val attempt = GuestCommitAttempt(now, now() + deadlineMs)
        if (isMainThread()) {
            pending[key] = attempt
            return try {
                if (attempt.claim()) apply(attempt) else EXPIRED_MESSAGE
            } finally {
                pending.remove(key, attempt)
            }
        }
        pending[key] = attempt
        val latch = CountDownLatch(1)
        val result = AtomicReference<String?>()
        val error = AtomicReference<Throwable>()
        post {
            try {
                result.set(if (attempt.claim()) apply(attempt) else EXPIRED_MESSAGE)
            } catch (t: Throwable) {
                error.set(t)
            } finally {
                pending.remove(key, attempt)
                latch.countDown()
            }
        }
        if (!await(latch, deadlineMs)) {
            pending.remove(key, attempt)
            attempt.abandon()
            throw IllegalStateException("Renderer main thread did not answer the Guest commit in time")
        }
        error.get()?.let { throw it }
        return result.get()
    }

    /** The Host superseded or abandoned this attachment. */
    fun discard(key: PackageKey) {
        pending.remove(key)?.abandon()
    }

    companion object {
        const val EXPIRED_MESSAGE = "The Guest commit attempt expired before the renderer applied it"
        const val COMMIT_DEADLINE_MS = 15_000L
    }
}
