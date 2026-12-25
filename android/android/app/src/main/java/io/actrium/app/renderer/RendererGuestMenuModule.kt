package io.actrium.app.renderer

import android.graphics.Color
import android.graphics.Rect
import android.graphics.drawable.ColorDrawable
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.BaseAdapter
import android.widget.ListView
import android.widget.PopupWindow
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

/** Owns renderer-root-scoped native menus without requiring an Activity. */
internal object RendererGuestMenus {
    private data class Pending(
        val root: ReactRootView,
        val popup: PopupWindow,
        val promise: Promise,
        var result: String? = null,
        var completed: Boolean = false,
    )

    private val roots = mutableMapOf<String, WeakReference<ReactRootView>>()
    private val pending = mutableMapOf<String, Pending>()

    @Synchronized
    fun register(tabId: String, root: ReactRootView) {
        val previous = roots[tabId]?.get()
        roots[tabId] = WeakReference(root)
        if (previous !== root) pending.remove(tabId)?.let(::finish)
    }

    @Synchronized
    fun unregister(tabId: String, root: ReactRootView) {
        if (roots[tabId]?.get() === root) roots.remove(tabId)
        pending.remove(tabId)?.takeIf { it.root === root }?.let(::finish)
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
        val root = synchronized(this) { roots[tabId]?.get() }
        if (root == null) {
            promise.reject(GUEST_MENU_FAILED, "The Guest renderer is unavailable")
            return
        }
        root.post {
            var request: Pending? = null
            try {
                require(synchronized(this) { roots[tabId]?.get() } === root) {
                    "The Guest renderer is no longer active"
                }
                val popup = createPopup(root, content)
                val current = Pending(root, popup, promise)
                request = current
                synchronized(this) {
                    pending.remove(tabId)?.let(::finish)
                    pending[tabId] = current
                }
                popup.setOnDismissListener {
                    synchronized(this) {
                        if (pending[tabId] === current) pending.remove(tabId)
                        finish(current)
                    }
                }
                showPopup(root, content, popup)
            } catch (e: Exception) {
                val current = request
                synchronized(this) {
                    if (pending[tabId] === current) pending.remove(tabId)
                    if (current == null) {
                        promise.reject(GUEST_MENU_FAILED, e.message ?: "Could not present the Guest menu", e)
                    } else {
                        fail(current, e)
                    }
                }
            }
        }
    }

    private fun fail(request: Pending, error: Exception) {
        if (request.completed) return
        request.completed = true
        request.popup.dismiss()
        request.promise.reject(
            GUEST_MENU_FAILED,
            error.message ?: "Could not present the Guest menu",
            error,
        )
    }

    private fun finish(request: Pending) {
        if (request.completed) return
        request.completed = true
        request.popup.dismiss()
        request.promise.resolve(request.result)
    }

    private fun showPopup(root: ReactRootView, content: MenuContent, popup: PopupWindow) {
        require(root.width > 0 && root.height > 0) { "The Guest renderer has no visible bounds" }
        val rootLocation = IntArray(2)
        root.getLocationOnScreen(rootLocation)
        val visible = Rect()
        root.getWindowVisibleDisplayFrame(visible)
        require(visible.width() > 0 && visible.height() > 0) { "The Guest window is not visible" }

        val rootWidth = root.width.toDouble()
        val rootHeight = root.height.toDouble()
        val left = content.anchorX.coerceIn(0.0, rootWidth)
        val top = content.anchorY.coerceIn(0.0, rootHeight)
        val right = (content.anchorX + content.anchorWidth).coerceIn(0.0, rootWidth)
        val bottom = (content.anchorY + content.anchorHeight).coerceIn(0.0, rootHeight)
        val intersects = right > left && bottom > top
        val anchorLeft = if (intersects) left else 0.0
        val anchorTop = if (intersects) top else 0.0
        val anchorBottom = if (intersects) bottom else rootHeight

        val preferredX = rootLocation[0] + root.dp(anchorLeft)
        val belowY = rootLocation[1] + root.dp(anchorBottom)
        val aboveY = rootLocation[1] + root.dp(anchorTop) - popup.height
        val preferredY = if (belowY + popup.height <= visible.bottom) belowY else aboveY
        val x = preferredX.coerceIn(visible.left, max(visible.left, visible.right - popup.width))
        val y = preferredY.coerceIn(visible.top, max(visible.top, visible.bottom - popup.height))
        popup.showAtLocation(root, Gravity.NO_GRAVITY, x, y)
    }

    private fun createPopup(root: ReactRootView, content: MenuContent): PopupWindow {
        val context = root.context
        val density = context.resources.displayMetrics.density
        val horizontalPadding = (16 * density).roundToInt()
        val verticalPadding = (10 * density).roundToInt()
        val checkWidth = (24 * density).roundToInt()
        val adapter = GuestMenuAdapter(content, horizontalPadding, verticalPadding, checkWidth)
        val list = ListView(context).apply {
            this.adapter = adapter
            divider = ColorDrawable(Color.argb(28, 128, 128, 128))
            dividerHeight = max(1, density.roundToInt())
            overScrollMode = View.OVER_SCROLL_NEVER
            isVerticalScrollBarEnabled = true
        }
        val maxWidth = (320 * density).roundToInt()
        val minWidth = if (content.component == "Select") {
            root.dp(content.anchorWidth).coerceAtLeast((180 * density).roundToInt())
        } else {
            (180 * density).roundToInt()
        }
        var width = minWidth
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
        val maxHeight = (360 * density).roundToInt()
        val isLight = content.theme == "light"
        val popup = PopupWindow(
            list,
            width.coerceAtMost(maxWidth),
            height.coerceAtMost(maxHeight),
            true,
        ).apply {
            isOutsideTouchable = true
            setBackgroundDrawable(
                ColorDrawable(if (isLight) Color.WHITE else Color.rgb(45, 45, 48))
            )
            elevation = 8 * density
        }
        list.setOnItemClickListener { _, _, position, _ ->
            val item = content.items[position]
            if (!item.disabled) {
                synchronized(this) {
                    pending.values.firstOrNull { it.popup === popup }?.result = item.value
                }
                popup.dismiss()
            }
        }
        return popup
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
            val isLight = content.theme == "light"
            val enabledTextColor = if (isLight) Color.rgb(15, 17, 21) else Color.WHITE
            val disabledTextColor = if (isLight) Color.rgb(153, 153, 153) else Color.GRAY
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
