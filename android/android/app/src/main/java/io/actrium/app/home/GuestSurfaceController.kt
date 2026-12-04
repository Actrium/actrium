package io.actrium.app.home

import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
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

    private var surfaceReady = false
    private var pendingAttach: (() -> Unit)? = null
    private var currentTabId: String? = null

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
     *  The verified package bytes travel with the attach. */
    fun showGuest(
        tabId: String,
        fingerprint: String,
        packageBytes: ByteArray,
        profileJson: String,
    ) {
        val previousTabId = currentTabId
        if (previousTabId != null && previousTabId != tabId) pool.closeTab(previousTabId)
        currentTabId = tabId
        surfaceView.visibility = View.VISIBLE
        surfaceView.requestFocus()
        val attach = { pool.attach(tabId, fingerprint, surfaceView, packageBytes, profileJson) }
        if (surfaceReady) {
            attach()
        } else {
            pendingAttach = attach
        }
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        surfaceReady = true
        pendingAttach?.invoke()
        pendingAttach = null
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        currentTabId?.let { pool.setViewport(it, width, height) }
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        surfaceReady = false
    }
}
