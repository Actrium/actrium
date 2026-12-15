package io.actrium.app.renderer

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Runs the blocking renderer `commitPackage` Binder calls on dedicated
 * daemon threads, serialized per tab.
 *
 * A claimed commit has no deadline: the renderer may still be swapping the
 * view hierarchy and unmounting the previous React root, and the Host must
 * report that attempt's actual outcome. Waiting on [RendererProcessPool]'s
 * shared executor would let one wedged renderer stall attach, close and
 * viewport work for every slot, so each tab's commit lane runs on its own
 * sacrificial thread.
 *
 * The lane also keeps one tab's commits in submission order. Independent
 * workers would let an older refresh whose worker was paused reach the
 * renderer after a newer refresh had already committed; the older commit
 * would then replace the newer root while the Host's revision checks and
 * sessions still belong to the newer one. Lanes are keyed by tab (the realm
 * name), so the map stays bounded, and different tabs remain independent.
 */
internal class RendererCommitDispatcher : AutoCloseable {
    private val closed = AtomicBoolean(false)
    private val executor = Executors.newCachedThreadPool { runnable ->
        Thread(runnable, "renderer-commit").apply { isDaemon = true }
    }
    private val lanes = ConcurrentHashMap<String, SerialLane>()

    /** Runs [block] after the tab's earlier commits. @return false when the
     *  dispatcher is shutting down. */
    fun dispatch(tabId: String, block: () -> Unit): Boolean {
        if (closed.get()) return false
        return lanes.computeIfAbsent(tabId) { SerialLane() }.execute(block)
    }

    override fun close() {
        if (!closed.compareAndSet(false, true)) return
        executor.shutdown()
    }

    /** Serializes one tab's commits without blocking other tabs. */
    private inner class SerialLane {
        private val tasks = ArrayDeque<() -> Unit>()
        private var active = false

        @Synchronized
        fun execute(block: () -> Unit): Boolean {
            tasks.addLast(block)
            return if (active) true else scheduleNext()
        }

        /** Runs the next queued commit on the shared pool. */
        @Synchronized
        private fun scheduleNext(): Boolean {
            val next = tasks.removeFirstOrNull()
            if (next == null) {
                active = false
                return true
            }
            active = true
            return try {
                executor.execute {
                    try {
                        next()
                    } finally {
                        scheduleNext()
                    }
                }
                true
            } catch (_: RejectedExecutionException) {
                active = false
                tasks.clear()
                false
            }
        }
    }
}
