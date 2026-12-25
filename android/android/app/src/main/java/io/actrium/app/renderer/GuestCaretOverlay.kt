package io.actrium.app.renderer

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.view.View
import android.widget.EditText

/**
 * Draws the Guest text caret itself.
 *
 * The renderer's hierarchy is windowless: once the Host IME editor owns the
 * input, the embedded window has no window focus, so TextView does not draw
 * its native cursor. The native caret is worse than missing on some ROMs
 * anyway — its insertion handle is a PopupWindow that cannot be added there
 * and crashes the process. This overlay is a sibling of the Guest root: it
 * never takes focus or touches, and it paints a 2dp bar at the focused
 * Editor's selection, in the Guest's own coordinate space.
 *
 * Blinking is driven from outside ([setBarVisible]) because a windowless
 * renderer has no vsync of its own: the caret only reaches the screen when
 * the renderer forces a frame after the phase changed.
 */
internal class GuestCaretOverlay(context: Context) : View(context) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        strokeWidth = 2f * resources.displayMetrics.density
        // Matches AppCompat's material deep teal accent: the Host's address
        // bar cursor uses the same theme colorControlActivated.
        color = DEFAULT_CARET_COLOR
    }
    private val fieldLocation = IntArray(2)
    private val overlayLocation = IntArray(2)
    private var field: EditText? = null
    private var caret: RectF? = null
    private var barVisible = true

    init {
        isClickable = false
        isFocusable = false
        isFocusableInTouchMode = false
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        setWillNotDraw(false)
    }

    /** Host-resolved cursor color (the Activity theme's
     *  `colorControlActivated`, the same value the address bar's native
     *  cursor uses). */
    fun setCaretColor(color: Int) {
        if (paint.color == color) return
        paint.color = color
        invalidate()
    }

    fun color(): Int = paint.color

    fun attachTo(field: EditText) {
        this.field = field
    }

    /** Stops targeting a field: erases any drawn bar. */
    fun detach() {
        field = null
        caret = null
        barVisible = true
        invalidate()
    }

    /** Blink phase. [visible] true paints the bar, false hides it. Returns
     *  true when the phase changed and a frame must be presented. */
    fun setBarVisible(visible: Boolean): Boolean {
        if (barVisible == visible) return false
        barVisible = visible
        invalidate()
        return true
    }

    /** Recomputes the bar from the attached field's current selection; true
     *  when the drawn geometry changed. */
    fun update(): Boolean {
        val next = field?.let(::compute)
        if (next == caret) return false
        caret = next
        invalidate()
        return true
    }

    override fun onDraw(canvas: Canvas) {
        val rect = caret ?: return
        if (!barVisible) return
        canvas.drawRect(rect.left, rect.top, rect.left + paint.strokeWidth, rect.bottom, paint)
    }

    private fun compute(field: EditText): RectF? {
        if (!field.isFocused || !field.isAttachedToWindow || !isAttachedToWindow) return null
        val layout = field.layout ?: return null
        val text = field.text ?: return null
        val offset = field.selectionEnd.coerceIn(0, text.length)
        val line = layout.getLineForOffset(offset)
        // Layout coordinates are relative to the text area; the view draws
        // it at its (total) padding and shifts it by its scroll.
        val x = field.totalPaddingLeft + layout.getPrimaryHorizontal(offset) - field.scrollX
        val top = field.totalPaddingTop + layout.getLineTop(line) - field.scrollY
        val bottom = field.totalPaddingTop + layout.getLineBottom(line) - field.scrollY
        field.getLocationInWindow(fieldLocation)
        getLocationInWindow(overlayLocation)
        val left = (fieldLocation[0] - overlayLocation[0] + x).toFloat()
        val caretTop = (fieldLocation[1] - overlayLocation[1] + top).toFloat()
        val caretBottom = (fieldLocation[1] - overlayLocation[1] + bottom).toFloat()
        return RectF(left, caretTop, left, caretBottom)
    }

    private companion object {
        const val DEFAULT_CARET_COLOR = 0xFF008577.toInt()
    }
}
