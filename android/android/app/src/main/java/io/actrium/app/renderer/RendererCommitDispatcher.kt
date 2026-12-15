package io.actrium.app.renderer

import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Runs the blocking renderer `commitPackage` Binder call on a dedicated
 * daemon thread.
 *
 * A claimed commit has no deadline: the renderer may still be swapping the
 * view hierarchy and unmounting the previous React root, and the Host must
 * report that attempt's actual outcome. Waiting on [RendererProcessPool]'s
 * shared executor would let one wedged renderer stall attach, close and
 * viewport work for every slot, so each commit occupies its own sacrificial
 * thread instead. The concurrent commits are naturally bounded by the
 * navigation attempts in flight.
 */
internal class RendererCommitDispatcher : AutoCloseable {
    private val closed = AtomicBoolean(false)
    private val executor = Executors.newCachedThreadPool { runnable ->
        Thread(runnable, "renderer-commit").apply { isDaemon = true }
    }

    /** @return false when the dispatcher is shutting down. */
    fun dispatch(block: () -> Unit): Boolean {
        if (closed.get()) return false
        return try {
            executor.execute(block)
            true
        } catch (_: RejectedExecutionException) {
            false
        }
    }

    override fun close() {
        if (!closed.compareAndSet(false, true)) return
        executor.shutdown()
    }
}
