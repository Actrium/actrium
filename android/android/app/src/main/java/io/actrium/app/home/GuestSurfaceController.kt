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
) : SurfaceHolder.Callback {

    /** The tab currently shown in the content area; null when blank. */
    var showingTabId: String? = null
        private set

    private var surfaceReady = false
    private var pendingAttach: (() -> Unit)? = null
    private var shownFrontRevision: String? = null
    private var shownAttachmentId: String? = null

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
        packageBytes: ByteArray,
        profileJson: String,
        frontRevision: String,
        attachmentId: String,
        reuseLoaded: Boolean = false,
        shouldEmbed: () -> Boolean = { true },
        onComplete: (result: RendererAttachResult, errorMessage: String?) -> Unit = { _, _ -> },
    ) {
        val previousTabId = showingTabId
        val previousFrontRevision = shownFrontRevision
        val previousAttachmentId = shownAttachmentId
        showingTabId = tabId
        shownFrontRevision = frontRevision
        shownAttachmentId = attachmentId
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
                shouldEmbed = {
                    showingTabId == tabId && shownFrontRevision == frontRevision &&
                        shownAttachmentId == attachmentId && shouldEmbed()
                },
            ) { result, errorMessage ->
                if (result == RendererAttachResult.FAILED && showingTabId == tabId &&
                    shownFrontRevision == frontRevision && shownAttachmentId == attachmentId
                ) {
                    showingTabId = previousTabId
                    shownFrontRevision = previousFrontRevision
                    shownAttachmentId = previousAttachmentId
                    if (previousTabId == null) showBlank()
                }
                onComplete(result, errorMessage)
            }
        }
        if (surfaceReady) {
            attach()
        } else {
            pendingAttach = attach
        }
    }

    /** Hides the content area for a fresh (blank) tab. The renderer sessions
     *  of other tabs keep running; the next showGuest replaces the surface. */
    fun showBlank() {
        showingTabId = null
        shownFrontRevision = null
        shownAttachmentId = null
        pendingAttach = null
        surfaceView.visibility = View.GONE
    }

    /** PNG thumbnail of the tab's guest, drawn by the renderer itself. The
     *  callback fires on the main thread; bytes are null on failure. */
    fun captureSnapshot(tabId: String, maxWidth: Int, callback: (ByteArray?) -> Unit) {
        pool.captureSnapshot(tabId, maxWidth, callback)
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        surfaceReady = true
        pendingAttach?.invoke()
        pendingAttach = null
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        showingTabId?.let { pool.setViewport(it, width, height) }
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        surfaceReady = false
    }
}
