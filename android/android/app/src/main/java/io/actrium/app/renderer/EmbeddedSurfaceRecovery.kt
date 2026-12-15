package io.actrium.app.renderer

/**
 * The embedded surface state and operations [EmbeddedSurfaceRecovery] drives.
 * Implemented by the service's per-tab surface record; extracted so the
 * scheduling and race handling can be tested off-device.
 */
internal interface ReconfigurableSurface {
    var width: Int
    var height: Int

    /** The host recreated its surface; a real re-configuration is still owed. */
    var needsReconfigure: Boolean

    /** A bounded recovery is already scheduled; later events must not add another. */
    var reconfigureScheduled: Boolean

    fun relayout(width: Int, height: Int)

    fun requestLayout()
}

/**
 * Re-configures a tab's embedded surface after the host's SurfaceView was
 * destroyed and recreated at the same size (an overlay Activity such as the
 * file picker came and went).
 *
 * SurfaceControlViewHost ignores relayout() when the size is unchanged, so the
 * child stays bound to the old surface and every Guest frame is dropped until
 * a real size change (an IME opening) happens to re-configure it. Recovery
 * steps the size down by one pixel and back.
 *
 * The recovery is scheduled from the native surface lifecycle with a fixed
 * delay: it never waits on Guest updates, so a quiet Guest still recovers and
 * continuous updates cannot postpone it.
 */
internal class EmbeddedSurfaceRecovery(
    private val post: (() -> Unit) -> Unit,
    private val postDelayed: (() -> Unit, Long) -> Unit,
    private val currentTab: (String) -> ReconfigurableSurface?,
    private val settleDelayMs: Long = SETTLE_DELAY_MS,
) {
    /** The host surface was recreated. Waits for valid dimensions if the tab
     *  has never been laid out; the following viewport update schedules then. */
    fun onSurfaceRecreated(tabId: String) {
        val tab = currentTab(tabId) ?: return
        tab.needsReconfigure = true
        scheduleIfReady(tabId, tab)
    }

    /** Applies a viewport change and schedules the pending recovery, if any. */
    fun onViewportChanged(tabId: String, tab: ReconfigurableSurface, width: Int, height: Int) {
        tab.width = width
        tab.height = height
        tab.relayout(width, height)
        scheduleIfReady(tabId, tab)
    }

    private fun scheduleIfReady(tabId: String, tab: ReconfigurableSurface) {
        if (!tab.needsReconfigure || tab.reconfigureScheduled) return
        if (tab.width <= 0 || tab.height <= 1) return
        tab.reconfigureScheduled = true
        postDelayed({ run(tabId, tab) }, settleDelayMs)
    }

    private fun run(tabId: String, tab: ReconfigurableSurface) {
        tab.reconfigureScheduled = false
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
        /** Lets the recreated host surface settle before stepping the size. */
        const val SETTLE_DELAY_MS = 150L
    }
}
