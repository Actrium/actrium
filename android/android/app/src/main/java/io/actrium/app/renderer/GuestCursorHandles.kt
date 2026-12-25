package io.actrium.app.renderer

import android.view.Gravity
import android.view.View
import android.widget.PopupWindow
import io.actrium.app.core.log.AppLog

/**
 * Whether this ROM lets a windowless (SurfaceControlViewHost) view hierarchy
 * add a PopupWindow.
 *
 * Android's text cursor and selection handles are PopupWindows. EMUI on some
 * Huawei devices rejects every window added from the renderer's windowless
 * root: the editor's next tap throws BadTokenException from the handle popup
 * inside a pre-draw, which kills the renderer process. Probing once at the
 * first Guest focus tells us whether the native caret handles are safe; where
 * they are not, Guest fields hide their native caret and the Host editor
 * proxy carries the input.
 */
internal object GuestCursorHandles {
    private const val TAG = "GuestCursorHandles"

    @Volatile
    private var supported: Boolean? = null

    /** True when the field may show its native caret/handles. */
    fun isSupported(field: View): Boolean = supported ?: probe(field).also { supported = it }

    private fun probe(field: View): Boolean {
        if (!field.isAttachedToWindow) return true
        val popup = PopupWindow(View(field.context), 1, 1)
        return try {
            popup.showAtLocation(field, Gravity.NO_GRAVITY, 0, 0)
            true
        } catch (e: Exception) {
            AppLog.w(TAG, e) { "windowless popups are rejected; hiding the Guest native caret" }
            false
        } finally {
            runCatching { popup.dismiss() }
        }
    }
}
