package io.actrium.app.home

import android.os.IBinder
import android.view.View
import io.actrium.app.renderer.RendererAttachResult
import io.actrium.app.renderer.RendererProcessPool

/**
 * Coordinates the content area with the renderer pool: hands the renderer the
 * host window token and the content area's on-screen placement, forwards
 * viewport changes, and keeps the renderer's window in step with whichever
 * content layer (guest, WebView or start page) the host is showing.
 *
 * The guest itself lives in a window owned by the renderer process, laid out
 * over this placeholder; the placeholder is never drawn.
 */
class GuestSurfaceController(
    private val placeholder: View,
    private val pool: RendererProcessPool,
    private val onDisplay: (String?) -> Unit,
) {
    /** The host Activity's window token, which a renderer window needs to
     *  belong to the Activity (see [activityToken]). Null until the
     *  host window exists. */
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

    /** Attachment currently embedded on screen, null while blank/pending. */
    val displayedAttachmentId: String? get() = displayed?.attachmentId

    /** The tab whose attach is still in flight, null when no attach is pending. */
    val pendingTabId: String? get() = pendingGuest?.tabId

    /** Attachment whose attach is still in flight, null when none is pending. */
    val pendingAttachmentId: String? get() = pendingGuest?.attachmentId

    private var attachedToWindow = false
    private var pendingWindowAttach: (() -> Unit)? = null
    private var displayed: DisplayedGuest? = null
        set(value) {
            val previous = field
            field = value
            onDisplay(value?.tabId)
            // The renderer's window paints above every host view, so it must
            // go away whenever another content layer replaces it.
            val hidden = previous?.tabId?.takeIf { it != value?.tabId }
            placeholder.visibility = if (value != null) View.VISIBLE else View.GONE
            hidden?.let(pool::hideTab)
        }
    private var pendingGuest: PendingGuest? = null

    init {
        // A just-added view has no window token yet; the renderer adds its
        // window only once this placeholder is attached to the host window.
        placeholder.addOnAttachStateChangeListener(object : View.OnAttachStateChangeListener {
            override fun onViewAttachedToWindow(v: View) {
                attachedToWindow = true
                activityToken = resolveActivityToken()
                val pending = pendingWindowAttach
                pendingWindowAttach = null
                if (pending != null) {
                    pending.invoke()
                    return
                }
                // A recreated host Activity left the renderer without a usable
                // parent token. Re-attach the displayed guest to the new window.
                displayed?.let { pool.surfaceRecreated(it.tabId) }
            }

            override fun onViewDetachedFromWindow(v: View) {
                attachedToWindow = false
            }
        })
        placeholder.addOnLayoutChangeListener { v, _, _, _, _, _, _, _, _ ->
            val tabId = displayed?.tabId ?: return@addOnLayoutChangeListener
            pool.setViewport(tabId)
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
        val context = placeholder.context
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
     *  placeholder is attached to the host window (a just-added view has no
     *  window token yet). The verified package bytes travel with the attach.
     *  Other tabs stay loaded in their renderer slots — closing a tab is the
     *  overview's job.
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
        pendingGuest = PendingGuest(tabId, frontRevision, attachmentId, displayed)
        var didEmbed = false
        val attach = {
            pool.attach(
                tabId = tabId,
                fingerprint = fingerprint,
                hostView = placeholder,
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
        if (attachedToWindow) {
            attach()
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
        displayed = null
        pendingGuest = null
        pendingWindowAttach = null
    }

    /** PNG thumbnail of the tab's guest, drawn by the renderer itself. The
     *  callback fires on the main thread; bytes are null on failure. */
    fun captureSnapshot(tabId: String, maxWidth: Int, callback: (ByteArray?) -> Unit) {
        pool.captureSnapshot(tabId, maxWidth, callback)
    }

    /** Hands window focus, and with it the keyboard, to the host or back to
     *  the displayed Guest. The Guest stays on screen either way. */
    fun setGuestFocusable(focusable: Boolean) {
        displayed?.let { pool.setTabFocusable(it.tabId, focusable) }
    }

    /** The host has taken the keyboard away from the Guest (see
     *  [setGuestFocusable]) and wants it back for the Guest when the user
     *  touches the Guest. The listener runs on the main thread, before the
     *  touch reaches the Guest. */
    fun onGuestWindowTouched(listener: () -> Unit) {
        pool.addGuestWindowTouchedListener { tabId ->
            if (displayed?.tabId == tabId) listener()
        }
    }
}
