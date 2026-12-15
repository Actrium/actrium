package io.actrium.app.home

import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import io.actrium.app.renderer.RendererAttachResult
import io.actrium.app.renderer.RendererProcessPool

/**
 * Coordinates the content-area SurfaceView with the renderer pool:
 * attaches the guest once the surface exists, forwards viewport changes.
 *
 * Input needs no forwarding: SurfaceControlViewHost dispatches touch to the
 * embedded view based on its on-screen placement.
 */
class GuestSurfaceController(
    private val surfaceView: SurfaceView,
    private val pool: RendererProcessPool,
    private val onDisplay: (String?) -> Unit,
) : SurfaceHolder.Callback {

    private data class DisplayedGuest(
        val tabId: String,
        val frontRevision: String,
        val attachmentId: String,
    )

    private data class PendingGuest(
        val tabId: String,
        val frontRevision: String,
        val attachmentId: String,
        val previousDisplayed: DisplayedGuest?,
    )

    /** The tab that owns the displayed surface, not a pending replacement. */
    val showingTabId: String? get() = displayed?.tabId

    private var surfaceReady = false
    private var pendingSurfaceAttach: (() -> Unit)? = null
    private var displayed: DisplayedGuest? = null
        set(value) {
            field = value
            onDisplay(value?.tabId)
        }
    private var pendingGuest: PendingGuest? = null

    init {
        surfaceView.holder.addCallback(this)
        // SurfaceView documents that an embedded SurfacePackage receives input
        // only when its surface is above the host surface.
        surfaceView.setZOrderOnTop(true)
        // The embedded renderer owns the InputConnection, but Android still
        // requires the host SurfaceView to participate in focus handling before
        // it can route IME focus to the child SurfacePackage.
        surfaceView.isFocusable = true
        surfaceView.isFocusableInTouchMode = true
    }

    /** Shows the tab's renderer in the content area, attaching once the
     *  surface is ready (a just-created SurfaceView has no surface yet).
     *  The verified package bytes travel with the attach. Other tabs stay
     *  loaded in their renderer slots — closing a tab is the overview's job.
     *
     *  [reuseLoaded] has the pool keep the renderer's live guest state
     *  instead of re-feeding the package (used when switching tabs). */
    fun showGuest(
        tabId: String,
        fingerprint: String,
        packageBytes: ByteArray?,
        profileJson: String,
        frontRevision: String,
        attachmentId: String,
        reuseLoaded: Boolean = false,
        isSystemPage: Boolean = false,
        shouldEmbed: () -> Boolean = { true },
        beforeCommit: () -> Unit = {},
        onComplete: (result: RendererAttachResult, errorMessage: String?) -> Unit = { _, _ -> },
    ) {
        pendingGuest = PendingGuest(tabId, frontRevision, attachmentId, displayed)
        surfaceView.visibility = View.VISIBLE
        surfaceView.requestFocus()
        val attach = {
            pool.attach(
                tabId = tabId,
                fingerprint = fingerprint,
                surfaceView = surfaceView,
                packageBytes = packageBytes,
                profileJson = profileJson,
                frontRevision = frontRevision,
                attachmentId = attachmentId,
                reuseLoaded = reuseLoaded,
                isSystemPage = isSystemPage,
                shouldEmbed = {
                    val pending = pendingGuest
                    pending != null && pending.tabId == tabId &&
                        pending.frontRevision == frontRevision && pending.attachmentId == attachmentId &&
                        shouldEmbed()
                },
                beforeCommit = beforeCommit,
                afterCommit = {
                    val pending = pendingGuest
                    if (pending != null && pending.tabId == tabId &&
                        pending.frontRevision == frontRevision && pending.attachmentId == attachmentId
                    ) {
                        displayed = DisplayedGuest(tabId, frontRevision, attachmentId)
                    }
                },
            ) { result, errorMessage ->
                val pending = pendingGuest
                val ownsPending = pending != null && pending.tabId == tabId &&
                    pending.frontRevision == frontRevision && pending.attachmentId == attachmentId
                if (ownsPending) {
                    if (result == RendererAttachResult.ATTACHED) {
                        pendingGuest = null
                    } else {
                        displayed = pending.previousDisplayed
                        pendingGuest = null
                        if (displayed == null) showBlank()
                    }
                }
                onComplete(result, errorMessage)
            }
        }
        if (surfaceReady) {
            attach()
        } else {
            pendingSurfaceAttach = attach
        }
    }

    /** Hides the content area for a fresh (blank) tab. The renderer sessions
     *  of other tabs keep running; the next showGuest replaces the surface. */
    fun showBlank() {
        displayed = null
        pendingGuest = null
        pendingSurfaceAttach = null
        surfaceView.visibility = View.GONE
    }

    /** PNG thumbnail of the tab's guest, drawn by the renderer itself. The
     *  callback fires on the main thread; bytes are null on failure. */
    fun captureSnapshot(tabId: String, maxWidth: Int, callback: (ByteArray?) -> Unit) {
        pool.captureSnapshot(tabId, maxWidth, callback)
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        surfaceReady = true
        val pending = pendingSurfaceAttach
        pendingSurfaceAttach = null
        if (pending != null) {
            pending.invoke()
            return
        }
        // An overlay Activity (the file picker) destroyed and recreated this
        // surface under a Guest that is still on screen. Tell the renderer so
        // the embedded child is re-configured before its frames are dropped.
        showingTabId?.let { pool.surfaceRecreated(it) }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        showingTabId?.let { pool.setViewport(it, width, height) }
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        surfaceReady = false
    }
}
