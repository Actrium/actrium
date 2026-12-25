package io.actrium.app.renderer

import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.Editable
import android.text.InputType
import android.text.Selection
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import android.view.ViewTreeObserver
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import android.widget.FrameLayout
import com.facebook.react.ReactRootView
import io.actrium.app.core.log.AppLog

/**
 * Bridges Guest text input to the Host's IME proxy when this ROM cannot use
 * the embedded surface as an IME target.
 *
 * On stock Android the renderer's EditText is itself the IME client: WMS
 * recognizes the SurfaceControlViewHost hierarchy as an "embedded" target and
 * the Guest's own showSoftInput works. Some ROMs (observed on Huawei devices)
 * only ever target the host Activity window, so the Guest's request is
 * ignored and no keyboard appears even though the field has focus. In that
 * case the Host keeps an invisible editor in its own window, and this object
 * mirrors the Host's edits back into the Guest's focused field.
 *
 * The Guest's JS text state stays authoritative: the Host only supplies the
 * IME connection and the visible keyboard. Every application of Host state
 * goes through the field's own Editable, so RN's TextWatcher emits the same
 * onChangeText/onSelectionChange events native typing would.
 */
internal object RendererIme {
    private const val TAG = "RendererIme"

    /** How long the embedded hierarchy's own IME path gets to accept the
     *  focused field before the Host editor takes over. The served view is
     *  registered synchronously with the show request, so this only covers
     *  scheduling, not keyboard animation. */
    private const val NATIVE_IME_TIMEOUT_MS = 300L

    /** Delay before a tap-induced re-offer, giving the native keyboard a
     *  chance to animate in where it works. */
    private const val TAP_OFFER_DELAY_MS = 300L

    /** A windowless renderer gets no frames while idle, so a programmatic
     *  autoFocus may never reach the focus listeners. This poll discovers the
     *  focused field independently of any traversal. */
    private const val DISCOVERY_POLL_MS = 250L

    /** Poll cadence for caret geometry, blink phase, and touch claim checks.
     *  A windowless renderer has no vsync; this cadence keeps the caret and
     *  the blink honest while the Host editor owns the input. */
    private const val POLL_MS = 80L

    /** Native cursor blink cadence (Android's 500 ms on/off toggle). */
    private const val CARET_BLINK_MS = 500L

    private class RootEntry(
        val tabId: String,
        val root: View,
        val focusListener: ViewTreeObserver.OnGlobalFocusChangeListener,
        val preDrawListener: ViewTreeObserver.OnPreDrawListener,
    )

    private val mainHandler = Handler(Looper.getMainLooper())
    private val entries = mutableMapOf<View, RootEntry>()
    /** Container installed by the surface host per tab (the surface viewer's
     *  first root): the only place that sees touches before a Guest editor. */
    private val containers = mutableMapOf<String, FrameLayout>()
    /** An in-flight touch claimed by the container gate (field + origin). */
    private var gestureField: EditText? = null
    private var gestureTabId: String? = null
    private var gestureDownX = 0f
    private var gestureDownY = 0f
    private var gestureDownAtMs = 0L
    private var gestureMoved = false
    private var focusedField: EditText? = null
    private var focusedRoot: View? = null
    private var focusedTabId: String? = null
    /** Set once the focused tab was offered to the Host for IME service. */
    private var offeredTabId: String? = null
    /** Set when the Host took the input away (address bar, dialog). A
     *  programmatic focus restore must not offer again until the user taps. */
    private var hostDismissedTabId: String? = null
    private var pendingNativeCheck: Runnable? = null
    private var discoveryScheduled = false
    /** Finds an auto-focused field when no traversal will report it. */
    private val discovery = object : Runnable {
        override fun run() {
            discoveryScheduled = false
            if (entries.isEmpty() || focusedField != null) return
            for (entry in entries.values.toList()) {
                if (!entry.root.isAttachedToWindow) continue
                val field = entry.root.findFocus() as? EditText ?: continue
                if (field.isAttachedToWindow && field.hasFocus()) {
                    onFieldFocused(entry.tabId, entry.root, field)
                    return
                }
            }
            scheduleDiscovery()
        }
    }

    /** Polls only while no field is tracked: a windowless renderer may never
     *  dispatch a programmatic autoFocus's global focus change. */
    private fun scheduleDiscovery() {
        if (discoveryScheduled || entries.isEmpty() || focusedField != null) return
        discoveryScheduled = true
        mainHandler.postDelayed(discovery, DISCOVERY_POLL_MS)
    }
    /** Bumped for every offer; stale Host mirrors are dropped. */
    private var sessionCounter = 0
    private var activeSession = 0
    /** Self-drawn carets, per tab, on ROMs where the native one cannot draw
     *  (no window focus in the windowless hierarchy) or would crash (its
     *  insertion handle is a PopupWindow the ROM rejects). */
    private val caretOverlays = mutableMapOf<String, GuestCaretOverlay>()
    /** Blink phase per tab; each phase change forces a frame, so the caret
     *  toggles at the platform's cursor blink cadence. */
    private val caretPhaseVisible = mutableMapOf<String, Boolean>()
    private val caretPhaseAtMs = mutableMapOf<String, Long>()
    private val caretPoll = object : Runnable {
        override fun run() {
            var keepPolling = false
            for ((tabId, overlay) in caretOverlays.toMap()) {
                val field = focusedField
                if (field != null && focusedTabId == tabId && field.isFocused) {
                    overlay.attachTo(field)
                    overlay.bringToFront()
                    var changed = overlay.update()
                    changed = advanceBlink(tabId, overlay) || changed
                    if (changed) RendererService.requestSurfaceReconfigure(tabId)
                    keepPolling = true
                } else {
                    overlay.detach()
                }
            }
            if (keepPolling) mainHandler.postDelayed(this, POLL_MS)
        }
    }

    private fun ensureCaretOverlay(tabId: String, field: EditText) {
        val container = findGuestContainer(field) ?: return
        var overlay = caretOverlays[tabId]
        if (overlay == null || overlay.parent !== container) {
            (overlay?.parent as? ViewGroup)?.removeView(overlay)
            overlay = GuestCaretOverlay(field.context)
            container.addView(
                overlay,
                ViewGroup.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            caretOverlays[tabId] = overlay
            caretPhaseVisible[tabId] = true
            caretPhaseAtMs[tabId] = SystemClock.uptimeMillis()
        }
        overlay.setCaretColor(hostCaretColor ?: overlay.color())
        overlay.attachTo(field)
        overlay.bringToFront()
        var changed = overlay.update()
        changed = advanceBlink(tabId, overlay) || changed
        if (changed) RendererService.requestSurfaceReconfigure(tabId)
        mainHandler.removeCallbacks(caretPoll)
        mainHandler.postDelayed(caretPoll, POLL_MS)
    }

    /** Toggles the blink phase once the platform interval elapsed; returns
     *  true when the phase changed (so a frame must be presented). */
    private fun advanceBlink(tabId: String, overlay: GuestCaretOverlay): Boolean {
        val now = SystemClock.uptimeMillis()
        val last = caretPhaseAtMs[tabId] ?: now
        if (now - last < caretBlinkMs()) return false
        caretPhaseAtMs[tabId] = now
        val next = caretPhaseVisible[tabId] != true
        caretPhaseVisible[tabId] = next
        return overlay.setBarVisible(next)
    }
    /** A fresh edit/selection restarts the visible phase, like a native
     *  caret. The geometry sync usually detects the move itself, so the
     *  blink timer resets only when the position actually changed. */
    private fun restartCaretBlink(tabId: String) {
        caretPhaseVisible[tabId] = true
        caretPhaseAtMs[tabId] = SystemClock.uptimeMillis()
        caretOverlays[tabId]?.setBarVisible(true)
    }

    /** The frame that hosts the Guest's React root inside the surface. The
     *  ReactRootView's parent is the stable container the surface viewer
     *  installs; the renderer's own root may be that container itself. */
    private fun findGuestContainer(field: View): ViewGroup? {
        var view: View? = field
        while (view != null) {
            if (view is ReactRootView) return view.parent as? ViewGroup
            view = view.parent as? View
        }
        return field.rootView as? ViewGroup
    }

    /** Repaints the caret after the selection/text changed without an event
     *  this object can observe (Host mirror, tap, layout). */
    private fun syncCaret(tabId: String) {
        val overlay = caretOverlays[tabId] ?: return
        val field = focusedField
        if (field == null || focusedTabId != tabId || !field.isFocused) {
            overlay.detach()
            return
        }
        overlay.attachTo(field)
        val moved = overlay.update()
        if (moved) restartCaretBlink(tabId)
        if (moved) RendererService.requestSurfaceReconfigure(tabId)
    }

    private fun removeCaretOverlay(tabId: String) {
        val overlay = caretOverlays.remove(tabId) ?: return
        caretPhaseVisible.remove(tabId)
        caretPhaseAtMs.remove(tabId)
        (overlay.parent as? ViewGroup)?.removeView(overlay)
        overlay.detach()
        mainHandler.removeCallbacks(caretPoll)
    }

    /** The Host Activity's `colorControlActivated` (its native cursor color,
     *  used by the address bar too), or null until the Host reports it. */
    private var hostCaretColor: Int? = null

    /** Host-reported cursor color; applied to any live caret immediately. */
    fun setCaretColor(tabId: String, color: Int) {
        hostCaretColor = color
        for ((id, overlay) in caretOverlays) {
            overlay.setCaretColor(color)
            if (id == tabId) RendererService.requestSurfaceReconfigure(id)
        }
    }

    /** Platform blink interval: the same rhythm the address bar's native
     *  cursor follows (700 ms visible, 500 ms hidden on stock Android). */
    private fun caretBlinkMs(): Long = CARET_BLINK_MS

    /** The surface viewer created the tab's stable container. Its touch gate
     *  must be in place before any Guest renders. */
    fun registerContainer(tabId: String, container: FrameLayout) {
        containers[tabId] = container
        GuestSurfaceContainer.setTouchInterceptor(container) { event ->
            interceptGuestTouch(tabId, container, event)
        }
    }

    /** The tab's container is gone (tab closed or its surface host rebuilt). */
    fun unregisterContainer(tabId: String) {
        containers.remove(tabId)
    }

    /** Container-level gate, in front of every Guest editor. On ROMs that
     *  reject windowless PopupWindows, any touch on a Guest text field is
     *  claimed here so the native editor never starts a long-press or
     *  double-tap selection — its selection handles cannot open and would
     *  kill this process. A plain tap is replayed as "focus, move the caret,
     *  bring the keyboard back"; long-presses and drags are swallowed. */
    private fun interceptGuestTouch(tabId: String, container: FrameLayout, event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                if (GuestCursorHandles.isSupported(container)) return false
                val field = findEditTextAt(container, event.x, event.y) ?: return false
                gestureField = field
                gestureTabId = tabId
                gestureDownX = event.x
                gestureDownY = event.y
                gestureDownAtMs = SystemClock.uptimeMillis()
                gestureMoved = false
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (gestureField == null) return false
                val dx = event.x - gestureDownX
                val dy = event.y - gestureDownY
                val slop = ViewConfiguration.get(container.context).scaledTouchSlop
                if (dx * dx + dy * dy > slop * slop) gestureMoved = true
                return true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                val field = gestureField ?: return false
                val tab = gestureTabId
                val isTap = event.actionMasked == MotionEvent.ACTION_UP && !gestureMoved &&
                    SystemClock.uptimeMillis() - gestureDownAtMs < ViewConfiguration.getLongPressTimeout()
                gestureField = null
                gestureTabId = null
                if (isTap && tab == tabId) handleGuardedTap(tab, field, event.x, event.y)
                return true
            }
        }
        return gestureField != null
    }

    /** The deepest [EditText] whose bounds contain the container-relative
     *  point, or null when the touch is on other Guest content. */
    private fun findEditTextAt(container: View, x: Float, y: Float): EditText? {
        val containerLoc = IntArray(2)
        container.getLocationInWindow(containerLoc)
        return findEditText(container, containerLoc, x, y)
    }

    private fun findEditText(view: View, containerLoc: IntArray, x: Float, y: Float): EditText? {
        if (view.visibility != View.VISIBLE) return null
        if (view is EditText) {
            val loc = IntArray(2)
            view.getLocationInWindow(loc)
            val left = loc[0] - containerLoc[0]
            val top = loc[1] - containerLoc[1]
            if (x >= left && x < left + view.width && y >= top && y < top + view.height) return view
            return null
        }
        if (view is ViewGroup) {
            for (i in 0 until view.childCount) {
                findEditText(view.getChildAt(i), containerLoc, x, y)?.let { return it }
            }
        }
        return null
    }

    /** Replays a claimed tap on a guarded field: focus it if needed, put the
     *  caret at the tapped offset, and ask the Host for the keyboard. */
    private fun handleGuardedTap(tabId: String, field: EditText, x: Float, y: Float) {
        // A user gesture may take the input back from the address bar/dialog.
        hostDismissedTabId = null
        moveCaretToTap(tabId, field, x, y)
        if (!field.isFocused) {
            field.requestFocus()
            // requestFocus ran onFieldFocused, which may have armed the
            // native-IME fallback; the user's tap is an explicit Host IME
            // request, so that stale fallback must not race this one.
            cancelPendingNativeCheck()
        }
        if (focusedField === field) {
            syncCaret(tabId)
            offerToHost(tabId, field, fromTap = true)
            RendererService.requestSurfaceReconfigure(tabId)
        }
    }

    private fun moveCaretToTap(tabId: String, field: EditText, x: Float, y: Float) {
        val container = containers[tabId] ?: return
        val containerLoc = IntArray(2)
        container.getLocationInWindow(containerLoc)
        val fieldLoc = IntArray(2)
        field.getLocationInWindow(fieldLoc)
        val left = fieldLoc[0] - containerLoc[0]
        val top = fieldLoc[1] - containerLoc[1]
        val layout = field.layout ?: return
        val text = field.text ?: return
        val localX = x - left + field.scrollX - field.totalPaddingLeft
        val localY = y - top + field.scrollY - field.totalPaddingTop
        val line = layout.getLineForVertical(localY.toInt())
        val offset = layout.getOffsetForHorizontal(line, localX).coerceIn(0, text.length)
        field.setSelection(offset)
    }

    /** Starts watching [root]'s focus traversal. Roots mount before they are
     *  adopted, so this also covers a candidate that auto-focuses its field. */
    fun attach(tabId: String, root: View) {
        if (entries.containsKey(root)) return
        val focusListener = ViewTreeObserver.OnGlobalFocusChangeListener { oldFocus, newFocus ->
            when {
                newFocus is EditText -> onFieldFocused(tabId, root, newFocus)
                oldFocus is EditText -> onFieldBlurred(tabId, oldFocus)
            }
        }
        // A windowless renderer has no Activity driving frames, so a
        // programmatic autoFocus can sit undispatched until the next input
        // or settle repaint. Discover the focused field on every frame: the
        // first frame after mount (or after the user's tap) reports it.
        val preDrawListener = ViewTreeObserver.OnPreDrawListener {
            if (focusedField == null) {
                (root.findFocus() as? EditText)
                    ?.takeIf { it.isAttachedToWindow }
                    ?.let { onFieldFocused(tabId, root, it) }
            }
            true
        }
        root.viewTreeObserver.addOnGlobalFocusChangeListener(focusListener)
        root.viewTreeObserver.addOnPreDrawListener(preDrawListener)
        entries[root] = RootEntry(tabId, root, focusListener, preDrawListener)
        scheduleDiscovery()
        // A Guest that auto-focuses its field during mount may do so before
        // this listener exists; report it once the hierarchy settles.
        root.post { refresh(tabId) }
    }

    /** Stops watching one root. Only the tab's actually focused root clears
     *  the session; a released candidate must not end the displayed Guest's
     *  text entry. */
    fun detach(root: View) {
        val entry = entries.remove(root) ?: return
        runCatching {
            entry.root.viewTreeObserver.removeOnGlobalFocusChangeListener(entry.focusListener)
            entry.root.viewTreeObserver.removeOnPreDrawListener(entry.preDrawListener)
        }
        if (entries.isEmpty()) {
            mainHandler.removeCallbacks(discovery)
            discoveryScheduled = false
        }
        if (focusedRoot === entry.root) {
            cancelPendingNativeCheck()
            focusedField = null
            focusedRoot = null
            focusedTabId = null
            if (hostDismissedTabId == entry.tabId) hostDismissedTabId = null
            removeCaretOverlay(entry.tabId)
            dismissProxy(entry.tabId)
        }
    }

    /** Applies the Host editor's state to the Guest's focused field. */
    fun applyState(
        tabId: String,
        sessionId: Int,
        text: String,
        selectionStart: Int,
        selectionEnd: Int,
    ) {
        val field = focusedField ?: return
        if (focusedTabId != tabId || sessionId != activeSession) return
        val editable = field.text ?: return
        field.beginBatchEdit()
        try {
            ImeTextSync.replacement(editable.toString(), text)?.let { replacement ->
                editable.replace(
                    replacement.start,
                    replacement.currentEnd,
                    text,
                    replacement.start,
                    replacement.incomingEnd,
                )
            }
            // A native composition that preceded the Host takeover must not
            // keep underlining text the Host editor now owns.
            BaseInputConnection.removeComposingSpans(editable)
            val start = selectionStart.coerceIn(0, editable.length)
            val end = selectionEnd.coerceIn(start, editable.length)
            Selection.setSelection(editable, start, end)
        } finally {
            field.endBatchEdit()
        }
        // The Host drives typing: keep the drawn caret at the new selection.
        syncCaret(tabId)
    }

    /** Runs the Host editor's IME action (search/send/done/...) on the Guest
     *  field, so RN's onSubmitEditing and blur behavior still apply. */
    fun performAction(tabId: String, sessionId: Int, actionId: Int) {
        val field = focusedField ?: return
        if (focusedTabId != tabId || sessionId != activeSession) return
        field.onEditorAction(actionId)
    }

    /** The Host displayed the tab: such a field may have reported while the
     *  Host could not accept the report, so offer again. Also discovers a
     *  field that focused before this object watched its root. */
    fun refresh(tabId: String) {
        // The tab is (re)displayed or a new root was adopted: a fresh
        // autoFocus is the Guest's own intent again.
        if (hostDismissedTabId == tabId) hostDismissedTabId = null
        syncCaret(tabId)
        val field = focusedField
        if (field != null && focusedTabId == tabId) {
            if (field.hasFocus()) offerToHost(tabId, field, fromTap = false)
            return
        }
        for (entry in entries.values) {
            if (entry.tabId != tabId || !entry.root.isAttachedToWindow) continue
            val candidate = entry.root.findFocus() as? EditText ?: continue
            if (candidate.isAttachedToWindow && candidate.hasFocus()) {
                onFieldFocused(tabId, entry.root, candidate)
                return
            }
        }
    }

    /** The Host editor lost focus (address bar, dialog): drop the Guest
     *  field's focus so both processes agree the session ended. An automatic
     *  focus restore (ViewRootImpl) must not take the IME back. */
    fun blur(tabId: String) {
        val field = focusedField ?: return
        if (focusedTabId != tabId || !field.hasFocus()) return
        hostDismissedTabId = tabId
        field.clearFocus()
    }

    private fun onFieldFocused(tabId: String, root: View, field: EditText) {
        focusedField = field
        focusedRoot = root
        focusedTabId = tabId
        cancelPendingNativeCheck()
        // A ROM that cannot add windowless PopupWindows would crash on this
        // field's caret pin and on the text-selection handles, which are all
        // PopupWindows. The Host editor supplies the input there, and the
        // Guest field keeps its text without any native selection UI.
        val handlesSafe = GuestCursorHandles.isSupported(field)
        if (!handlesSafe) {
            // Hide the native caret: the editor's insertion handle is a
            // PopupWindow this ROM rejects, and the windowless window has no
            // focus for TextView to draw the native caret anyway. The overlay
            // paints the caret in the Guest's own coordinate space.
            field.isCursorVisible = false
            field.isLongClickable = false
            ensureCaretOverlay(tabId, field)
        }
        // The Host took the input away (address bar/dialog). A focus restore
        // may re-focus this field, but only the user's tap may bring the IME
        // back — otherwise the Host keeps stealing focus from the user's
        // current editor.
        if (hostDismissedTabId == tabId) return
        // A field that opts out of the soft keyboard owns its input method;
        // never force a keyboard (or the Host editor) onto it.
        if (!field.showSoftInputOnFocus) {
            dismissProxy(tabId)
            return
        }
        // Focus can move between two fields of the same tab while the Host
        // may already serve the tab: report the new field immediately instead
        // of letting the old field's text stand behind the keyboard.
        if (offeredTabId == tabId) {
            offerToHost(tabId, field, fromTap = false)
            return
        }
        // Try the embedded hierarchy's own IME path first: on ROMs that
        // accept embedded targets it is the stock native experience.
        field.requestFocus()
        val imm = field.context.getSystemService(InputMethodManager::class.java)
        imm?.restartInput(field)
        imm?.showSoftInput(field, InputMethodManager.SHOW_IMPLICIT)
        val check = Runnable {
            pendingNativeCheck = null
            if (focusedField !== field || focusedTabId != tabId) return@Runnable
            val served = imm != null && imm.isActive(field) && imm.isAcceptingText
            AppLog.i(TAG) { "Guest field in $tabId: embedded IME served=$served; asking the Host" }
            offerToHost(tabId, field, fromTap = false)
        }
        pendingNativeCheck = check
        mainHandler.postDelayed(check, NATIVE_IME_TIMEOUT_MS)
    }

    private fun onFieldBlurred(tabId: String, field: EditText) {
        if (focusedField !== field) return
        cancelPendingNativeCheck()
        focusedField = null
        focusedRoot = null
        focusedTabId = null
        val overlay = caretOverlays[tabId]
        if (overlay != null) {
            // Erase the drawn caret even though no new frame is coming by
            // itself.
            overlay.detach()
            RendererService.requestSurfaceReconfigure(tabId)
        }
        dismissProxy(tabId)
        scheduleDiscovery()
    }

    private fun offerToHost(tabId: String, field: EditText, fromTap: Boolean) {
        offeredTabId = tabId
        activeSession = ++sessionCounter
        val imm = field.context.getSystemService(InputMethodManager::class.java)
        // A visible keyboard is not proof that this field can type into it:
        // ROMs may route the request to the Host window's focused SurfaceView,
        // which is not an editor. Only this process can tell whether its own
        // field is actually the served view.
        val served = imm != null && imm.isActive(field) && imm.isAcceptingText
        val config = Bundle().apply {
            putInt(GuestImeContract.KEY_INPUT_TYPE, field.inputType)
            putInt(GuestImeContract.KEY_IME_OPTIONS, field.imeOptions)
            putBoolean(GuestImeContract.KEY_SINGLE_LINE, isSingleLine(field))
            putString(GuestImeContract.KEY_TEXT, field.text?.toString().orEmpty())
            putInt(GuestImeContract.KEY_SELECTION_START, field.selectionStart.coerceAtLeast(0))
            putInt(GuestImeContract.KEY_SELECTION_END, field.selectionEnd.coerceAtLeast(0))
            putInt(GuestImeContract.KEY_SESSION_ID, activeSession)
            putBoolean(GuestImeContract.KEY_HOST_IME_NEEDED, !served)
            putBoolean(GuestImeContract.KEY_FROM_TAP, fromTap)
        }
        RendererService.requestGuestImeProxy(tabId, config)
    }

    private fun dismissProxy(tabId: String) {
        if (offeredTabId != tabId) return
        offeredTabId = null
        RendererService.dismissGuestImeProxy(tabId)
    }

    private fun cancelPendingNativeCheck() {
        pendingNativeCheck?.let(mainHandler::removeCallbacks)
        pendingNativeCheck = null
    }

    private fun isSingleLine(field: EditText): Boolean =
        field.maxLines == 1 && field.inputType and InputType.TYPE_TEXT_FLAG_MULTI_LINE == 0
}
