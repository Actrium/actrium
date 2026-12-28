package io.actrium.app.home

import android.os.IBinder
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import io.actrium.app.renderer.GuestPresentation
import io.actrium.app.renderer.RendererAttachResult
import io.actrium.app.renderer.RendererProcessPool

/**
 * Coordinates the content area with the renderer pool, in one of two modes
 * (see [GuestPresentation]):
 *
 *  - embedded (API 33+): the host view is a SurfaceView; the renderer's
 *    SurfacePackage is attached to it, and the viewport follows the
 *    SurfaceView's surface. Input and the IME are routed by the platform.
 *  - Activity window (below API 33): the host view is a placeholder; the
 *    renderer shows the guest in a window of its own over the content area,
 *    and the controller hands it the Activity token and placement, forwards
 *    viewport and focus changes, and keeps the window in step with the
 *    content layer (guest, WebView or start page).
 */
class GuestSurfaceController(
    private val hostView: View,
    private val pool: RendererProcessPool,
    private val onDisplay: (String?) -> Unit,
) : SurfaceHolder.Callback {
    private val embedded = GuestPresentation.useEmbeddedSurface
    private val surfaceView: SurfaceView? = hostView as? SurfaceView

    /** The host Activity's window token, which a renderer window needs to
     *  belong to the Activity (see [activityToken]). Null until the
     *  host window exists. Only used on the Activity-window path. */
    private var activityToken: IBinder? = null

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

    /** Notified on the main thread with a tab that stops being the displayed
     *  guest: another guest takes the surface, or the content area goes
     *  blank. The overview only captures the tab still on screen, so the
     *  shell records this last frame as the tab's card. */
    var onDisplayedGuestLeaving: ((String) -> Unit)? = null

    /** Attachment currently embedded on screen, null while blank/pending. */
    val displayedAttachmentId: String? get() = displayed?.attachmentId

    /** The tab whose attach is still in flight, null when no attach is pending. */
    val pendingTabId: String? get() = pendingGuest?.tabId

    /** Attachment whose attach is still in flight, null when none is pending. */
    val pendingAttachmentId: String? get() = pendingGuest?.attachmentId

    private var surfaceReady = false
    private var pendingSurfaceAttach: (() -> Unit)? = null
    private var attachedToWindow = false
    private var pendingWindowAttach: (() -> Unit)? = null
    private var displayed: DisplayedGuest? = null
        set(value) {
            val previous = field
            field = value
            onDisplay(value?.tabId)
            if (embedded) {
                // The SurfaceView sits in the host's view hierarchy; it is
                // just hidden while another content layer is on top.
                hostView.visibility = if (value != null) View.VISIBLE else View.GONE
            } else {
                // The renderer's window paints above every host view, so it
                // must go away whenever another content layer replaces it.
                val hidden = previous?.tabId?.takeIf { it != value?.tabId }
                hostView.visibility = if (value != null) View.VISIBLE else View.GONE
                hidden?.let(pool::hideTab)
            }
        }
    private var pendingGuest: PendingGuest? = null

    init {
        if (embedded) {
            // SurfaceView documents that an embedded SurfacePackage receives
            // input only when its surface is above the host surface.
            surfaceView?.setZOrderOnTop(true)
            // The embedded renderer owns the InputConnection, but Android
            // still requires the host SurfaceView to participate in focus
            // handling before it can route IME focus to the child package.
            surfaceView?.isFocusable = true
            surfaceView?.isFocusableInTouchMode = true
            surfaceView?.holder?.addCallback(this)
        } else {
            // A just-added view has no window token yet; the renderer adds
            // its window only once this placeholder is attached to the host.
            hostView.addOnAttachStateChangeListener(object : View.OnAttachStateChangeListener {
                override fun onViewAttachedToWindow(v: View) {
                    attachedToWindow = true
                    activityToken = resolveActivityToken()
                    val pending = pendingWindowAttach
                    pendingWindowAttach = null
                    if (pending != null) {
                        pending.invoke()
                        return
                    }
                    // A recreated host Activity left the renderer without a
                    // usable parent token. Re-attach the displayed guest to
                    // the new window.
                    displayed?.let { pool.surfaceRecreated(it.tabId, activityToken) }
                }

                override fun onViewDetachedFromWindow(v: View) {
                    attachedToWindow = false
                }
            })
            hostView.addOnLayoutChangeListener { v, _, _, _, _, _, _, _, _ ->
                val tabId = displayed?.tabId ?: return@addOnLayoutChangeListener
                pool.setViewport(tabId)
            }
        }
    }

    /** True while a newer showGuest request still owns the pending completion. */
    val hasPendingGuest: Boolean get() = pendingGuest != null

    /** Resolves the host Activity's token through the platform's own path.
     *  A Context that is an Activity hands out its own WindowManager, which
     *  fills a view's layout token with the Activity token when it adds the
     *  view — the same step that lets a Dialog open as part of its Activity.
     *  A throwaway view collects it. Returns null outside an Activity. */
    private fun resolveActivityToken(): IBinder? {
        val context = hostView.context
        if (context !is android.app.Activity) return null
        val windowManager = context.windowManager
        val probe = View(context)
        return try {
            windowManager.addView(
                probe,
                android.view.WindowManager.LayoutParams(1, 1, android.view.WindowManager.LayoutParams.TYPE_APPLICATION),
            )
            (probe.layoutParams as? android.view.WindowManager.LayoutParams)?.token
        } catch (e: Exception) {
            null
        } finally {
            runCatching { windowManager.removeViewImmediate(probe) }
        }
    }

    /** Shows the tab's renderer in the content area, attaching once the
     *  hosting view is ready (a just-created SurfaceView has no surface yet;
     *  a just-added placeholder has no window token yet). The verified
     *  package bytes travel with the attach. Other tabs stay loaded in their
     *  renderer slots — closing a tab is the overview's job.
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
        onComplete: (result: RendererAttachResult, errorMessage: String?, embedded: Boolean) -> Unit =
            { _, _, _ -> },
    ) {
        displayed?.tabId?.takeIf { it != tabId }?.let { leaving ->
            onDisplayedGuestLeaving?.invoke(leaving)
        }
        pendingGuest = PendingGuest(tabId, frontRevision, attachmentId, displayed)
        if (embedded) {
            surfaceView?.visibility = View.VISIBLE
            surfaceView?.requestFocus()
        }
        var didEmbed = false
        val attach = {
            pool.attach(
                tabId = tabId,
                fingerprint = fingerprint,
                hostView = hostView,
                activityToken = activityToken,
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
                afterPublication = {
                    advancePublishedOwner(tabId, frontRevision, attachmentId)
                },
                afterCommit = {
                    didEmbed = true
                    if (embedded) hostView.visibility = View.VISIBLE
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
                    when (result) {
                        RendererAttachResult.ATTACHED -> pendingGuest = null
                        RendererAttachResult.INVALIDATED -> {
                            val previous = pending.previousDisplayed
                            if (!didEmbed && previous != null && previous.tabId != tabId) {
                                // Only the failed tab was invalidated. Keep
                                // the unrelated healthy surface and its active
                                // tab selection visible.
                                displayed = previous
                                pendingGuest = null
                            } else {
                                // The failed tab's old root or newly embedded
                                // surface is unreliable and must not be shown.
                                displayed = null
                                showBlank()
                            }
                        }
                        else -> {
                            displayed = pending.previousDisplayed
                            pendingGuest = null
                            if (displayed == null) showBlank()
                        }
                    }
                }
                onComplete(result, errorMessage, didEmbed)
            }
        }
        if (if (embedded) surfaceReady else attachedToWindow) {
            attach()
        } else if (embedded) {
            pendingSurfaceAttach = attach
        } else {
            pendingWindowAttach = attach
        }
    }

    /** An acknowledged adoption may replace a root inside an already embedded
     *  surface. Advance that owner even when a newer navigation blocks embed. */
    private fun advancePublishedOwner(tabId: String, frontRevision: String, attachmentId: String) {
        val owner = DisplayedGuest(tabId, frontRevision, attachmentId)
        if (displayed != null && displayed?.tabId == tabId) displayed = owner
        pendingGuest?.let { pending ->
            if (pending.previousDisplayed?.tabId == tabId) {
                pendingGuest = pending.copy(previousDisplayed = owner)
            }
        }
    }

    /** Drops an invalidated renderer owner from both the visible surface and
     *  every pending fallback without touching a newer tab instance. */
    fun invalidateOwner(tabId: String, frontRevision: String, attachmentId: String) {
        fun DisplayedGuest.matches(): Boolean =
            this.tabId == tabId && this.frontRevision == frontRevision &&
                this.attachmentId == attachmentId

        displayed?.let {
            if (it.matches()) {
                displayed = null
            }
        }
        pendingGuest?.let { pending ->
            if (pending.previousDisplayed?.matches() == true) {
                pendingGuest = pending.copy(previousDisplayed = null)
            }
        }
    }

    /** Hides the content area for a fresh (blank) tab. The renderer sessions
     *  of other tabs keep running; the next showGuest replaces the surface. */
    fun showBlank() {
        displayed?.tabId?.let { leaving -> onDisplayedGuestLeaving?.invoke(leaving) }
        displayed = null
        pendingGuest = null
        pendingSurfaceAttach = null
        pendingWindowAttach = null
    }

    /** PNG thumbnail of the tab's guest, drawn by the renderer itself. The
     *  callback fires on the main thread; bytes are null on failure. */
    fun captureSnapshot(tabId: String, maxWidth: Int, callback: (ByteArray?) -> Unit) {
        pool.captureSnapshot(tabId, maxWidth, callback)
    }

    /** Hands window focus, and with it the keyboard, to the host or back to
     *  the displayed Guest. The Guest stays on screen either way. No-op on
     *  the embedded path, where the platform routes focus itself. */
    fun setGuestFocusable(focusable: Boolean) {
        if (embedded) return
        displayed?.let { pool.setTabFocusable(it.tabId, focusable) }
    }

    /** The host has taken the keyboard away from the Guest (see
     *  [setGuestFocusable]) and wants it back for the Guest when the user
     *  touches the Guest. The listener runs on the main thread, before the
     *  touch reaches the Guest. Window path only. */
    fun onGuestWindowTouched(listener: () -> Unit) {
        if (embedded) return
        pool.addGuestWindowTouchedListener { tabId ->
            if (displayed?.tabId == tabId) listener()
        }
    }

    /** Back pressed while the displayed Guest's window held the focus. The
     *  host runs its normal Back handling for the displayed tab. Window path
     *  only. */
    fun onGuestWindowBack(listener: () -> Unit) {
        if (embedded) return
        pool.addGuestWindowBackListener { tabId ->
            if (displayed?.tabId == tabId) listener()
        }
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        if (!embedded) return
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
        showingTabId?.let { pool.surfaceRecreatedEmbedded(it) }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        if (!embedded) return
        showingTabId?.let { pool.setViewportEmbedded(it, width, height) }
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        if (!embedded) return
        surfaceReady = false
    }
}
