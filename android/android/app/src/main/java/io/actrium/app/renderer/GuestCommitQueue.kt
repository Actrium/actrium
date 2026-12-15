package io.actrium.app.renderer

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

/** Identifies one Host attachment attempt of a tab's staged Guest package. */
internal data class PackageKey(val tabId: String, val attachmentId: String)

/**
 * One Host `commitPackage` attempt.
 *
 * Cancellation and committing are mutually exclusive transitions of a single
 * state: the renderer main thread claims the attempt immediately before it
 * swaps the mounted Guest, while the Host's waiting thread cancels it once
 * its deadline expires or the attachment is discarded. Whichever transition
 * wins decides the outcome — a cancelled attempt is never applied, and a
 * claimed commit is always reported with its actual result.
 */
internal class GuestCommitAttempt {
    private enum class State { PENDING, COMMITTING, CANCELLED }

    private val state = AtomicReference(State.PENDING)

    /** Claims the right to swap; false once the attempt was cancelled. */
    fun claim(): Boolean = state.compareAndSet(State.PENDING, State.COMMITTING)

    /** Whether the Host already cancelled this attempt. */
    fun isCancelled(): Boolean = state.get() == State.CANCELLED

    /** Cancels a pending attempt. True when the attempt will not be applied
     *  (including an earlier cancellation); false once the commit claimed. */
    fun cancel(): Boolean = when {
        state.compareAndSet(State.PENDING, State.CANCELLED) -> true
        state.get() == State.CANCELLED -> true
        else -> false
    }
}

/**
 * Runs the Host's `commitPackage` work on the renderer main thread.
 *
 * The Host waits on a latch only until [deadlineMs]. If the deadline expires
 * first, [commit] cancels the attempt and the runnable that the main thread
 * eventually releases applies nothing; [apply] claims the attempt itself
 * immediately before its swap. If the commit already claimed the swap, the
 * waiter instead blocks for the commit's actual result, so a slow mount can
 * never make the Host report failure while the renderer replaced the Guest.
 * [discard] closes the same race for a superseded attachment whose commit is
 * still queued.
 */
internal class GuestCommitQueue(
    private val post: (() -> Unit) -> Unit,
    private val isMainThread: () -> Boolean,
    private val await: (CountDownLatch, Long) -> Boolean = { latch, timeoutMs ->
        latch.await(timeoutMs, TimeUnit.MILLISECONDS)
    },
    private val deadlineMs: Long = COMMIT_DEADLINE_MS,
) {
    private val pending = ConcurrentHashMap<PackageKey, GuestCommitAttempt>()

    /** Runs [apply] on the renderer main thread and returns its result (null
     *  on success). The attempt is cancelled first when the wait expires or
     *  the attachment is discarded; a claimed commit reports its actual
     *  outcome instead. */
    fun commit(key: PackageKey, apply: (GuestCommitAttempt) -> String?): String? {
        val attempt = GuestCommitAttempt()
        if (isMainThread()) {
            pending[key] = attempt
            return try {
                if (attempt.isCancelled()) EXPIRED_MESSAGE else apply(attempt)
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
                result.set(if (attempt.isCancelled()) EXPIRED_MESSAGE else apply(attempt))
            } catch (t: Throwable) {
                error.set(t)
            } finally {
                pending.remove(key, attempt)
                latch.countDown()
            }
        }
        if (!await(latch, deadlineMs)) {
            if (attempt.cancel()) {
                pending.remove(key, attempt)
                throw IllegalStateException("Renderer main thread did not answer the Guest commit in time")
            }
            // The commit claimed the swap before the deadline. Wait for its
            // actual outcome so the Host and renderer cannot disagree about
            // the active Guest.
            latch.await()
        }
        error.get()?.let { throw it }
        return result.get()
    }

    /** The Host superseded or abandoned this attachment. */
    fun discard(key: PackageKey) {
        pending.remove(key)?.cancel()
    }

    companion object {
        const val EXPIRED_MESSAGE = "The Guest commit attempt expired before the renderer applied it"
        const val COMMIT_DEADLINE_MS = 15_000L
    }
}
