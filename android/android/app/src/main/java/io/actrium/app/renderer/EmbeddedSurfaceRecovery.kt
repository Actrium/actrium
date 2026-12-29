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

    /** A bounded fallback is armed for the current [recoveryGeneration]. */
    var deadlineScheduled: Boolean

    /** Monotonic per-recovery marker. Every [EmbeddedSurfaceRecovery.markNeedsReconfigure]
     *  bumps it so a stale deadline callback can never consume a newer recovery. */
    var recoveryGeneration: Int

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
 * Two triggers share one flag. The Guest Host requests a presentation on a
 * fixed pace while its UI updates (the proven timing, since the guest only
 * redraws after the host surface is ready). Independently,
 * [markNeedsReconfigure] arms a bounded deadline so a quiet Guest, or one that
 * updates forever, still recovers.
 *
 * Each deadline callback carries the [ReconfigurableSurface.recoveryGeneration]
 * it was armed for; a callback whose generation has since advanced is dropped,
 * so an earlier fallback never consumes a later recreation's recovery.
 */
internal class EmbeddedSurfaceRecovery(
    private val post: (() -> Unit) -> Unit,
    private val postDelayed: (() -> Unit, Long) -> Unit,
    private val currentTab: (String) -> ReconfigurableSurface?,
    private val deadlineMs: Long = RECOVERY_DEADLINE_MS,
) {
    /** Marks the tab and arms a bounded fallback for this recovery. */
    fun markNeedsReconfigure(tabId: String) {
        val tab = currentTab(tabId) ?: return
        tab.needsReconfigure = true
        tab.recoveryGeneration += 1
        val generation = tab.recoveryGeneration
        tab.deadlineScheduled = true
        postDelayed({ run(tabId, tab, generation) }, deadlineMs)
    }

    /** The Guest Host's settle path: recover now if a recovery is pending.
     *  Captures the surface and its generation up front so a request queued
     *  behind a surface replacement or a newer recreation on the same surface
     *  cannot recover the wrong recovery. */
    fun requestReconfigure(tabId: String) {
        val tab = currentTab(tabId) ?: return
        val generation = tab.recoveryGeneration
        post {
            if (currentTab(tabId) !== tab) return@post
            if (!tab.needsReconfigure) return@post
            run(tabId, tab, generation)
        }
    }

    /** The Guest Host's paced presentation request for the normal
     *  (non-recovery) case.
     *
     *  The renderer process has no Activity driving vsync, so a Fabric commit
     *  can mount without a frame ever being presented: the Guest's next
     *  interaction only becomes visible after the following input event. The
     *  same size-step trick used by recovery forces a real buffer
     *  reconfiguration and presents the pending frame.
     *
     *  Deliberately leaves [ReconfigurableSurface.needsReconfigure] and the
     *  armed deadline untouched: this is a repaint, not a recovery, and a
     *  real recovery must still run if one is pending. */
    fun forceFrame(tabId: String) {
        val tab = currentTab(tabId) ?: return
        val generation = tab.recoveryGeneration
        post {
            if (currentTab(tabId) !== tab) return@post
            // A recovery marked since this request owns the surface now; its
            // own relayout is the one that must reach the screen.
            if (tab.recoveryGeneration != generation) return@post
            relayoutDance(tabId, tab)
        }
    }

    /** Applies a viewport change and re-arms the fallback if a recovery is
     *  still pending (e.g. the tab had no valid size when it was marked). */
    fun onViewportChanged(tabId: String, tab: ReconfigurableSurface, width: Int, height: Int) {
        tab.width = width
        tab.height = height
        tab.relayout(width, height)
        if (tab.needsReconfigure && !tab.deadlineScheduled) {
            val generation = tab.recoveryGeneration
            tab.deadlineScheduled = true
            postDelayed({ run(tabId, tab, generation) }, deadlineMs)
        }
    }

    private fun run(tabId: String, tab: ReconfigurableSurface, generation: Int) {
        // A stale deadline must not clear the flag, re-arm state, or touch the
        // surface of a recovery that a newer mark superseded.
        if (tab.recoveryGeneration != generation) return
        tab.deadlineScheduled = false
        if (currentTab(tabId) !== tab || !tab.needsReconfigure) return
        // A tab with no valid size keeps its flag: the viewport change or the
        // re-armed fallback must still recover it once dimensions arrive.
        if (relayoutDance(tabId, tab)) tab.needsReconfigure = false
    }

    /** Steps the size down by one pixel and restores it, forcing a real
     *  buffer reconfiguration so pending child frames reach the screen.
     *  Returns false when the current size cannot host the dance. */
    private fun relayoutDance(tabId: String, tab: ReconfigurableSurface): Boolean {
        val width = tab.width
        val height = tab.height
        if (width <= 0 || height <= 1) return false
        tab.relayout(width, height - 1)
        // The restore must wait for the shrunk traversal to commit: posting it
        // immediately lets ViewRootImpl coalesce the two relayouts back into
        // the original size, which is a no-op to the window manager and never
        // reconfigures the surface.
        postDelayed({
            // A newer viewport or a replacement tab owns the surface by now;
            // its relayout is the final state, so leave the size alone.
            if (currentTab(tabId) !== tab) return@postDelayed
            if (tab.width != width || tab.height != height) return@postDelayed
            tab.relayout(width, height)
            tab.requestLayout()
        }, RECOVERY_RESTORE_DELAY_MS)
        return true
    }

    companion object {
        /** Bounded fallback: recover even if no Guest presentation arrives.
         *  Longer than the Host's presentation pace so the paced request
         *  triggers first in the common case and this only catches a quiet or
         *  busy Guest. */
        const val RECOVERY_DEADLINE_MS = 3_000L

        /** Lets the shrunk relayout commit its own traversal before the
         *  restore is posted; without this the pair coalesces into a no-op. */
        private const val RECOVERY_RESTORE_DELAY_MS = 100L
    }
}
