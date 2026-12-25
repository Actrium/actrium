package io.actrium.app.home

import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import android.widget.FrameLayout
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import io.actrium.app.core.log.AppLog
import io.actrium.app.renderer.GuestImeContract

/**
 * Serves Guest text input from the Host window on ROMs that refuse to use the
 * embedded renderer surface as an IME target (observed on Huawei devices):
 * the Guest's own showSoftInput is ignored there and no keyboard appears.
 *
 * The proxy is a 1x1 transparent EditText in the Activity window, so the
 * system treats it exactly like the address bar's editor. Every edit, caret
 * move and composition is mirrored to the renderer's focused Guest field; the
 * Guest's own JS text state stays authoritative. Nothing here displays Guest
 * content — only the IME connection and visibility live in this window.
 */
internal class GuestImeProxy(
    private val activity: AppCompatActivity,
    private val container: FrameLayout,
    private val onState: (
        tabId: String,
        sessionId: Int,
        text: String,
        selectionStart: Int,
        selectionEnd: Int,
    ) -> Unit,
    private val onAction: (tabId: String, sessionId: Int, actionId: Int) -> Unit,
    private val onGuestBlur: (tabId: String) -> Unit,
    /** Reports the Host's native cursor color whenever a session activates. */
    private val onCaretColor: (tabId: String, color: Int) -> Unit = { _, _ -> },
) {
    private val editor = ProxyEditText(activity)
    private val handler = Handler(Looper.getMainLooper())
    private var activeTabId: String? = null
    private var activeSessionId = 0
    private var suppressMirror = false
    private var mirrorScheduled = false

    init {
        editor.apply {
            background = null
            alpha = 0f
            isClickable = false
            isLongClickable = false
            isFocusable = true
            isFocusableInTouchMode = true
            showSoftInputOnFocus = true
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }
        container.addView(
            editor,
            FrameLayout.LayoutParams(1, 1).apply { gravity = Gravity.TOP or Gravity.START },
        )
        editor.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
            override fun afterTextChanged(s: Editable?) = scheduleMirror()
        })
        editor.selectionListener = ::scheduleMirror
        editor.setOnEditorActionListener { _, actionId, _ ->
            val tabId = activeTabId
            if (tabId != null && actionId != EditorInfo.IME_ACTION_NONE) {
                onAction(tabId, activeSessionId, actionId)
            }
            tabId != null
        }
        editor.setOnFocusChangeListener { _, hasFocus ->
            if (hasFocus || suppressMirror) return@setOnFocusChangeListener
            // The address bar or a dialog took the editor: end the session and
            // blur the remote field so both processes agree it is over. The
            // keyboard is the new focus owner's to manage — hiding it here
            // would trip the shell's keyboard-height heuristic and drop
            // address-bar editing.
            val tabId = activeTabId ?: return@setOnFocusChangeListener
            end(hideIme = false)
            onGuestBlur(tabId)
        }
    }

    /** The Guest reports that [tabId]'s focused field asked its own IME to
     *  show, with the field's current editor state. Serves it here only when
     *  the renderer's own field is not the IME's served view: a keyboard that
     *  the renderer cannot type into is worse than none. */
    fun offer(tabId: String, config: Bundle) {
        if (activeTabId != null) {
            // The editor already owns the keyboard: this is a field move
            // within the served tab, or a switch that must follow the new
            // field.
            activate(tabId, config)
            return
        }
        if (!config.getBoolean(GuestImeContract.KEY_HOST_IME_NEEDED, true)) {
            AppLog.i(TAG) { "Guest field in $tabId reached its own IME; Host editor not needed" }
            return
        }
        // The renderer's field is not the served view. The system keyboard may
        // even be on screen (a ROM routed the request to this window's
        // SurfaceView), but no editor can receive what the user types; serve
        // the field from this window's editor instead.
        activate(tabId, config)
    }

    /** Makes the Guest field [tabId] the Host editor's content and shows the
     *  keyboard. A second request for the same tab (focus moved between two
     *  fields) only replaces the content and keeps the keyboard up. */
    fun activate(tabId: String, config: Bundle) {
        val wasActive = activeTabId == tabId
        if (activeTabId != tabId) end(hideIme = true)
        activeTabId = tabId
        activeSessionId = config.getInt(GuestImeContract.KEY_SESSION_ID, 0)
        if (!wasActive) {
            AppLog.i(TAG) { "Host IME editor serves the Guest field in $tabId" }
        }
        onCaretColor(tabId, caretColor())
        suppressMirror = true
        try {
            val multiline = !config.getBoolean(GuestImeContract.KEY_SINGLE_LINE, true)
            editor.inputType = config.getInt(
                GuestImeContract.KEY_INPUT_TYPE,
                InputType.TYPE_CLASS_TEXT,
            )
            editor.imeOptions = config.getInt(
                GuestImeContract.KEY_IME_OPTIONS,
                EditorInfo.IME_ACTION_UNSPECIFIED,
            )
            editor.setSingleLine(!multiline)
            editor.setText(config.getString(GuestImeContract.KEY_TEXT).orEmpty())
            val length = editor.text?.length ?: 0
            val start = config.getInt(GuestImeContract.KEY_SELECTION_START, length).coerceIn(0, length)
            val end = config.getInt(GuestImeContract.KEY_SELECTION_END, start).coerceIn(start, length)
            editor.setSelection(start, end)
        } finally {
            suppressMirror = false
        }
        editor.requestFocus()
        if (!editor.hasFocus()) {
            // The window was not ready for focus yet (a surface swap can be
            // in flight); retry once on the next frame.
            editor.post {
                if (activeTabId == tabId) {
                    editor.requestFocus()
                    showKeyboard()
                }
            }
        }
        showKeyboard()
    }

    /** The renderer's Guest field blurred; tear the Host editor session down
     *  without reporting a blur back. */
    fun dismiss(tabId: String) {
        if (activeTabId == tabId) end(hideIme = true)
    }

    /** The Activity is going to the background: hide the keyboard but keep the
     *  session, so resuming while the Guest field still has focus restores it
     *  the way the Guest's own keyboard would. */
    fun onPause() = hideKeyboard()

    fun onResume() {
        if (activeTabId != null && editor.hasFocus()) showKeyboard()
    }

    /** The Activity window regained focus (a dialog closed, the app came
     *  back): restore the keyboard the Guest field still expects. */
    fun onWindowFocused() {
        if (activeTabId != null && editor.hasFocus() && !isImeVisible()) showKeyboard()
    }

    fun close() {
        end(hideIme = true)
        container.removeView(editor)
    }

    /** Whether this window currently shows the input method. The Host is the
     *  authority on visibility: a ROM can report a served Guest field while
     *  never drawing the keyboard. */
    private fun isImeVisible(): Boolean =
        ViewCompat.getRootWindowInsets(container)
            ?.isVisible(WindowInsetsCompat.Type.ime()) == true

    private fun end(hideIme: Boolean) {
        val tabId = activeTabId ?: return
        activeTabId = null
        activeSessionId = 0
        AppLog.i(TAG) { "Host IME editor released $tabId (hideIme=$hideIme)" }
        releaseEditor(hideIme)
    }

    /** Hides the keyboard and clears the editor. Skipped when a newer session
     *  took over while the release was pending. */
    private fun releaseEditor(hideIme: Boolean) {
        if (activeTabId != null) return
        suppressMirror = true
        try {
            if (hideIme) hideKeyboard()
            editor.clearFocus()
            editor.setText("")
        } finally {
            suppressMirror = false
        }
    }

    private fun showKeyboard() {
        // A just-focused editor can miss the first request on some IMEs; the
        // window insets controller is the platform's guaranteed scheduling
        // path, and the retry covers an IME that was still attaching.
        if (!requestShow()) {
            editor.postDelayed({ requestShow() }, SHOW_RETRY_MS)
        }
        WindowCompat.getInsetsController(activity.window, editor).show(WindowInsetsCompat.Type.ime())
    }

    private fun requestShow(): Boolean =
        activity.getSystemService(InputMethodManager::class.java)
            ?.showSoftInput(editor, InputMethodManager.SHOW_IMPLICIT) == true

    private fun hideKeyboard() {
        activity.getSystemService(InputMethodManager::class.java)
            ?.hideSoftInputFromWindow(editor.windowToken, 0)
        WindowCompat.getInsetsController(activity.window, editor).hide(WindowInsetsCompat.Type.ime())
    }

    /** The native cursor color of this window: the theme attribute the
     *  address bar's EditText cursor resolves (colorControlActivated, normally
     *  the AppCompat accent). Falls back to the accent. */
    private fun caretColor(): Int {
        val attrs = activity.obtainStyledAttributes(
            intArrayOf(androidx.appcompat.R.attr.colorControlActivated),
        )
        return try {
            attrs.getColor(0, DEFAULT_CARET_COLOR)
        } catch (e: Exception) {
            DEFAULT_CARET_COLOR
        } finally {
            attrs.recycle()
        }
    }

    private fun scheduleMirror() {
        if (suppressMirror || mirrorScheduled) return
        val tabId = activeTabId ?: return
        mirrorScheduled = true
        handler.post {
            mirrorScheduled = false
            if (suppressMirror || activeTabId != tabId || !editor.hasFocus()) return@post
            val text = editor.text ?: return@post
            onState(
                tabId,
                activeSessionId,
                text.toString(),
                editor.selectionStart.coerceAtLeast(0),
                editor.selectionEnd.coerceAtLeast(0),
            )
        }
    }

    /** EditText with a public caret hook; the IME moves the caret without
     *  changing the text, and the Guest must follow. */
    private class ProxyEditText(context: android.content.Context) : EditText(context) {
        var selectionListener: (() -> Unit)? = null

        override fun onSelectionChanged(selStart: Int, selEnd: Int) {
            super.onSelectionChanged(selStart, selEnd)
            selectionListener?.invoke()
        }
    }

    private companion object {
        const val TAG = "GuestImeProxy"
        const val SHOW_RETRY_MS = 120L
        /** AppCompat's material deep teal accent (#008577); only used when
         *  the theme resolves no colorControlActivated. */
        const val DEFAULT_CARET_COLOR = 0xFF008577.toInt()
    }
}
