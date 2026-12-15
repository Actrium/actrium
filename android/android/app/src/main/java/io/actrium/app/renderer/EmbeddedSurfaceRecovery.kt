package io.actrium.app.renderer

/**
 * The embedded surface state and operations [EmbeddedSurfaceRecovery] drives.
 * Implemented by the service's per-tab surface record; extracted so the
 * scheduling and race handling can be tested off-device.
 */
internal interface ReconfigurableSurface {
    var width: Int
    var height: Int

    /** A real re-configuration is owed before the child's frames reach the
     *  screen again. Set on attach and on surface recreation. */
    var needsReconfigure: Boolean

    /** A bounded fallback is armed; later marks must not arm another. */
    var deadlineScheduled: Boolean

    fun relayout(width: Int, height: Int)

    fun requestLayout()
}

/**
 * Re-configures a tab's embedded surface so its frames stop being dropped.
 *
 * The embedded child is bound to the host's surface; when that binding goes
 * stale (the host SurfaceView was recreated at the same size by an overlay
 * Activity such as the file picker, or the very first attach races the host
 * surface), the child keeps committing frames that never reach the screen. A
 * same-size relayout is a no-op to the window manager, so recovery steps the
 * size down by one pixel and back, forcing a real buffer reconfiguration.
 *
 * Two triggers share one flag. The Guest Host requests a reconfigure once its
 * UI settles (the proven timing, since the guest only redraws after the host
 * surface is ready). Independently, [markNeedsReconfigure] arms a bounded
 * deadline so a quiet Guest, or one that updates forever, still recovers.
 */
internal class EmbeddedSurfaceRecovery(
    private val post: (() -> Unit) -> Unit,
    private val postDelayed: (() -> Unit, Long) -> Unit,
    private val currentTab: (String) -> ReconfigurableSurface?,
    private val deadlineMs: Long = RECOVERY_DEADLINE_MS,
) {
    /** Marks the tab and arms the bounded fallback. Idempotent. */
    fun markNeedsReconfigure(tabId: String) {
        val tab = currentTab(tabId) ?: return
        tab.needsReconfigure = true
        if (!tab.deadlineScheduled) {
            tab.deadlineScheduled = true
            postDelayed({ run(tabId, tab) }, deadlineMs)
        }
    }

    /** The Guest Host's settle path: recover now if a recreation is pending.
     *  Runs on the main thread (posted) since it touches the surface. */
    fun requestReconfigure(tabId: String) {
        post {
            val tab = currentTab(tabId) ?: return@post
            if (!tab.needsReconfigure) return@post
            run(tabId, tab)
        }
    }

    /** Applies a viewport change and re-arms the fallback if a recovery is
     *  still pending (e.g. the tab had no valid size when it was marked). */
    fun onViewportChanged(tabId: String, tab: ReconfigurableSurface, width: Int, height: Int) {
        tab.width = width
        tab.height = height
        tab.relayout(width, height)
        if (tab.needsReconfigure && !tab.deadlineScheduled) {
            tab.deadlineScheduled = true
            postDelayed({ run(tabId, tab) }, deadlineMs)
        }
    }

    private fun run(tabId: String, tab: ReconfigurableSurface) {
        tab.deadlineScheduled = false
        if (currentTab(tabId) !== tab || !tab.needsReconfigure) return
        val width = tab.width
        val height = tab.height
        if (width <= 0 || height <= 1) return
        tab.needsReconfigure = false
        tab.relayout(width, height - 1)
        post {
            // A newer viewport or a replacement tab owns the surface by now;
            // its relayout is the final state, so leave the size alone.
            if (currentTab(tabId) !== tab) return@post
            if (tab.width != width || tab.height != height) return@post
            tab.relayout(width, height)
            tab.requestLayout()
        }
    }

    companion object {
        /** Bounded fallback: recover even if no Guest update ever settles.
         *  Longer than the settle path's debounce so the settle triggers first
         *  in the common case and this only catches a quiet or busy Guest. */
        const val RECOVERY_DEADLINE_MS = 3_000L
    }
}
