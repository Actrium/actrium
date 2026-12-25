package io.actrium.app.renderer

import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.BaseAdapter
import android.widget.FrameLayout
import android.widget.ListView
import android.widget.TextView
import com.facebook.react.ReactRootView
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReactContextBaseJavaModule
import com.facebook.react.bridge.ReactMethod
import org.json.JSONObject
import java.lang.ref.WeakReference
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * Owns renderer-root-scoped native menus without requiring an Activity.
 *
 * The Guest draws inside a SurfaceControlViewHost embedded in the Host's
 * window, so this process never owns a window of its own. A PopupWindow adds
 * a second window whose token the embedded surface cannot provide: most
 * window managers tolerate it, but Huawei's rejects it with a
 * BadTokenException ("token that is not a window"), which surfaced as a
 * Guest menu failure on those devices. The menu is therefore an overlay view
 * inside the surface that already contains its anchor: no window is added
 * and the menu is clipped to the Guest viewport, like the content it belongs
 * to.
 */
internal object RendererGuestMenus {
    private class Registration(
        val view: WeakReference<ReactRootView>,
        /** Presents pending child frames. This process has no Activity
         *  driving vsync, so an overlay change requests a repaint instead of
         *  waiting for the next input event to expose it. */
        val present: () -> Unit,
    )

    private class Pending(
        val host: ViewGroup,
        val overlay: View,
        val present: () -> Unit,
        val promise: Promise,
        var result: String? = null,
        var completed: Boolean = false,
    )

    private val roots = mutableMapOf<String, Registration>()
    private val pending = mutableMapOf<String, Pending>()

    @Synchronized
    fun register(tabId: String, root: ReactRootView, present: () -> Unit) {
        val previous = roots[tabId]
        roots[tabId] = Registration(WeakReference(root), present)
        if (previous?.view?.get() !== root) pending.remove(tabId)?.let(::finish)
    }

    @Synchronized
    fun unregister(tabId: String, root: ReactRootView) {
        if (roots[tabId]?.view?.get() === root) {
            roots.remove(tabId)
            pending.remove(tabId)?.let(::finish)
        }
    }

    @Synchronized
    fun dismiss(tabId: String) {
        pending.remove(tabId)?.let(::finish)
    }

    @Synchronized
    fun dismissAll() {
        val active = pending.values.toList()
        pending.clear()
        active.forEach(::finish)
        roots.clear()
    }

    private fun show(tabId: String, content: MenuContent, promise: Promise) {
        val registration = synchronized(this) { roots[tabId] }
        val root = registration?.view?.get()
        if (root == null) {
            promise.reject(GUEST_MENU_FAILED, "The Guest renderer is unavailable")
            return
        }
        root.post {
            var request: Pending? = null
            try {
                require(synchronized(this) { roots[tabId]?.view?.get() } === root) {
                    "The Guest renderer is no longer active"
                }
                val menu = createMenu(tabId, root, content, registration.present, promise)
                request = menu
                synchronized(this) {
                    pending.remove(tabId)?.let(::finish)
                    pending[tabId] = menu
                }
                menu.host.addView(
                    menu.overlay,
                    FrameLayout.LayoutParams(
                        FrameLayout.LayoutParams.MATCH_PARENT,
                        FrameLayout.LayoutParams.MATCH_PARENT,
                    ),
                )
                menu.present()
            } catch (e: Exception) {
                val current = request
                synchronized(this) {
                    if (pending[tabId] === current) pending.remove(tabId)
                }
                if (current == null) {
                    promise.reject(GUEST_MENU_FAILED, e.message ?: "Could not present the Guest menu", e)
                } else {
                    fail(current, e)
                }
            }
        }
    }

    /** Dismisses [request] and reports [value] to the Guest. */
    private fun complete(tabId: String, request: Pending, value: String?) {
        if (request.completed) return
        request.result = value
        synchronized(this) {
            if (pending[tabId] === request) pending.remove(tabId)
        }
        finish(request)
    }

    private fun fail(request: Pending, error: Exception) {
        if (request.completed) return
        request.completed = true
        detach(request.overlay)
        request.present()
        request.promise.reject(
            GUEST_MENU_FAILED,
            error.message ?: "Could not present the Guest menu",
            error,
        )
    }

    private fun finish(request: Pending) {
        if (request.completed) return
        request.completed = true
        detach(request.overlay)
        request.present()
        request.promise.resolve(request.result)
    }

    private fun detach(view: View) {
        (view.parent as? ViewGroup)?.removeView(view)
    }

    private fun createMenu(
        tabId: String,
        root: ReactRootView,
        content: MenuContent,
        present: () -> Unit,
        promise: Promise,
    ): Pending {
        val host = root.parent as? ViewGroup
            ?: error("The Guest renderer is not attached to a surface")
        require(root.width > 0 && root.height > 0) { "The Guest renderer has no visible bounds" }
        val context = root.context
        val density = context.resources.displayMetrics.density
        val horizontalPadding = (16 * density).roundToInt()
        val verticalPadding = (10 * density).roundToInt()
        val checkWidth = (24 * density).roundToInt()
        val isDark = content.theme == "dark"
        val adapter = GuestMenuAdapter(content, horizontalPadding, verticalPadding, checkWidth)
        val list = ListView(context).apply {
            this.adapter = adapter
            divider = ColorDrawable(if (isDark) Color.argb(38, 255, 255, 255) else Color.argb(26, 0, 0, 0))
            dividerHeight = max(1, density.roundToInt())
            overScrollMode = View.OVER_SCROLL_NEVER
            isVerticalScrollBarEnabled = true
            background = GradientDrawable().apply {
                setColor(if (isDark) Color.rgb(45, 45, 48) else Color.WHITE)
                cornerRadius = 12 * density
            }
            clipToOutline = true
            elevation = 8 * density
        }

        // The menu never grows past the surface that hosts it: overflow would
        // be clipped by the embedded window, so the list scrolls instead.
        val maxWidth = (320 * density).roundToInt().coerceAtMost(root.width)
        val minWidth = if (content.component == "Select") {
            root.dp(content.anchorWidth).coerceAtLeast((180 * density).roundToInt())
        } else {
            (180 * density).roundToInt()
        }
        var width = minWidth.coerceAtMost(maxWidth)
        val measureWidth = View.MeasureSpec.makeMeasureSpec(maxWidth, View.MeasureSpec.AT_MOST)
        val measureUnspecified = View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED)
        for (index in 0 until adapter.count) {
            val item = adapter.getView(index, null, list)
            item.measure(measureWidth, measureUnspecified)
            width = max(width, min(item.measuredWidth, maxWidth))
        }
        width = width.coerceAtMost(maxWidth)
        val exactWidth = View.MeasureSpec.makeMeasureSpec(width, View.MeasureSpec.EXACTLY)
        var height = 0
        for (index in 0 until adapter.count) {
            val item = adapter.getView(index, null, list)
            item.measure(exactWidth, measureUnspecified)
            height += item.measuredHeight
        }
        height += list.dividerHeight * (adapter.count - 1).coerceAtLeast(0)
        val maxHeight = (360 * density).roundToInt().coerceAtMost(root.height)
        height = height.coerceAtMost(maxHeight)

        // Anchors arrive in Guest viewport dp and the overlay shares the
        // root's coordinate space, so no display-frame translation is needed.
        val viewportWidth = root.width / density.toDouble()
        val viewportHeight = root.height / density.toDouble()
        val left = content.anchorX.coerceIn(0.0, viewportWidth)
        val top = content.anchorY.coerceIn(0.0, viewportHeight)
        val right = (content.anchorX + content.anchorWidth).coerceIn(0.0, viewportWidth)
        val bottom = (content.anchorY + content.anchorHeight).coerceIn(0.0, viewportHeight)
        val intersects = right > left && bottom > top
        val anchorLeft = if (intersects) (left * density).roundToInt() else 0
        val anchorTop = if (intersects) (top * density).roundToInt() else 0
        val anchorBottom = if (intersects) (bottom * density).roundToInt() else root.height
        val below = anchorBottom
        val above = anchorTop - height
        val preferredTop = if (below + height <= root.height) below else above
        val x = anchorLeft.coerceIn(0, max(0, root.width - width))
        val y = preferredTop.coerceIn(0, max(0, root.height - height))

        val overlay = FrameLayout(context).apply {
            // An outside tap closes the menu instead of reaching the Guest.
            isClickable = true
        }
        overlay.addView(
            list,
            FrameLayout.LayoutParams(width, height).apply {
                leftMargin = x
                topMargin = y
            },
        )
        val request = Pending(host, overlay, present, promise)
        overlay.setOnClickListener { complete(tabId, request, null) }
        list.setOnItemClickListener { _, _, position, _ ->
            val item = content.items[position]
            if (!item.disabled) complete(tabId, request, item.value)
        }
        return request
    }

    private class GuestMenuAdapter(
        private val content: MenuContent,
        private val horizontalPadding: Int,
        private val verticalPadding: Int,
        private val checkWidth: Int,
    ) : BaseAdapter() {
        override fun getCount(): Int = content.items.size
        override fun getItem(position: Int): MenuItem = content.items[position]
        override fun getItemId(position: Int): Long = position.toLong()
        override fun areAllItemsEnabled(): Boolean = false
        override fun isEnabled(position: Int): Boolean = !getItem(position).disabled

        override fun getView(position: Int, convertView: View?, parent: ViewGroup): View {
            val item = getItem(position)
            val selected = item.value == content.selectedValue
            val isDark = content.theme == "dark"
            val enabledTextColor = if (isDark) Color.WHITE else Color.rgb(15, 17, 21)
            val disabledTextColor = if (isDark) Color.GRAY else Color.rgb(158, 163, 171)
            val view = convertView as? TextView ?: TextView(parent.context)
            return view.apply {
                text = if (selected) "✓  ${item.label}" else item.label
                gravity = Gravity.CENTER_VERTICAL
                setTextColor(if (item.disabled) disabledTextColor else enabledTextColor)
                textSize = 16f
                minHeight = (44 * parent.context.resources.displayMetrics.density).roundToInt()
                setPadding(
                    horizontalPadding + if (selected) 0 else checkWidth / 3,
                    verticalPadding,
                    horizontalPadding,
                    verticalPadding,
                )
            }
        }
    }

    private data class MenuContent(
        val component: String,
        val anchorX: Double,
        val anchorY: Double,
        val anchorWidth: Double,
        val anchorHeight: Double,
        val selectedValue: String?,
        val theme: String?,
        val items: List<MenuItem>,
    )

    private data class MenuItem(
        val value: String,
        val label: String,
        val disabled: Boolean,
    )

    private fun ReactRootView.dp(value: Double): Int = (value * resources.displayMetrics.density).roundToInt()

    private fun parse(contentJSON: String): MenuContent {
        require(contentJSON.toByteArray(Charsets.UTF_8).size <= MAX_REQUEST_BYTES) {
            "The Guest menu request is too large"
        }
        val content = JSONObject(contentJSON)
        val component = content.getString("component")
        require(component == "Menu" || component == "Select") { "The Guest menu component is invalid" }
        val anchor = content.getJSONObject("anchor")
        val x = anchor.getDouble("x")
        val y = anchor.getDouble("y")
        val width = anchor.getDouble("width")
        val height = anchor.getDouble("height")
        require(listOf(x, y, width, height).all { it.isFinite() && kotlin.math.abs(it) <= 100_000 } &&
            width > 0 && height > 0) { "The Guest menu anchor is invalid" }
        val values = content.getJSONArray("items")
        require(values.length() in 1..300) { "The Guest menu item count is invalid" }
        val items = (0 until values.length()).map { index ->
            val item = values.getJSONObject(index)
            val value = item.getString("value")
            val label = item.getString("label")
            require(value.toByteArray(Charsets.UTF_8).size in 1..128 &&
                label.toByteArray(Charsets.UTF_8).size in 1..160 &&
                label.none { it.isISOControl() }) { "The Guest menu item is invalid" }
            MenuItem(value, label, item.optBoolean("disabled", false))
        }
        require(items.map { it.value }.toSet().size == items.size) { "The Guest menu values must be unique" }
        val selected = if (content.has("selectedValue") && !content.isNull("selectedValue")) {
            content.getString("selectedValue")
        } else null
        require(selected == null || items.any { it.value == selected }) { "The selected menu value is invalid" }
        val theme = if (content.has("theme") && !content.isNull("theme")) {
            content.getString("theme")
        } else null
        require(theme == null || theme == "light" || theme == "dark") { "The Guest menu theme is invalid" }
        return MenuContent(component, x, y, width, height, selected, theme, items)
    }

    fun show(tabId: String, reloadKey: Int, contentJSON: String, promise: Promise) {
        try {
            require(reloadKey >= 0) { "The Guest reload key is invalid" }
            show(tabId, parse(contentJSON), promise)
        } catch (e: Exception) {
            promise.reject("INVALID_GUEST_MENU", e.message ?: "The Guest menu request is invalid", e)
        }
    }

    private const val MAX_REQUEST_BYTES = 96 * 1024
    private const val GUEST_MENU_FAILED = "guest_menu_failed"
}

/** Native bridge consumed by the shared createGuestMenuComponents wrapper. */
class RendererGuestMenuModule(reactContext: ReactApplicationContext) :
    ReactContextBaseJavaModule(reactContext) {
    override fun getName(): String = "GuestMenu"

    @ReactMethod
    fun show(tabId: String, reloadKey: Int, contentJSON: String, promise: Promise) {
        RendererGuestMenus.show(tabId, reloadKey, contentJSON, promise)
    }
}
