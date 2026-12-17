package io.actrium.app.renderer

/**
 * Trailing-edge presentation debounce for taps, renderer main thread only.
 *
 * A tap's Fabric commit lands after the touch dispatch returns, so the surface
 * reconfigure waits [delayMs]. A later tap on the same tab must slide that
 * deadline: a leading-edge timer would present before the latest commit and
 * leave its state off screen until the next input, which is the bug this
 * class exists to prevent. [release] cancels a pending presentation so a
 * closed tab is never forced by a stale timer.
 */
internal class TapPresentation(
    private val postDelayed: (Runnable, Long) -> Unit,
    private val removeCallbacks: (Runnable) -> Unit,
    private val present: (String) -> Unit,
    private val delayMs: Long = DEFAULT_DELAY_MS,
) {
    private val pending = HashMap<String, Runnable>()

    fun request(tabId: String) {
        val call = Runnable {
            pending.remove(tabId)
            present(tabId)
        }
        pending.put(tabId, call)?.let(removeCallbacks)
        postDelayed(call, delayMs)
    }

    fun release(tabId: String) {
        pending.remove(tabId)?.let(removeCallbacks)
    }

    companion object {
        /** Lets a tap's Fabric commit mount before the surface is reconfigured. */
        const val DEFAULT_DELAY_MS = 150L
    }
}
