package io.actrium.app.home

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.PopupMenu
import android.widget.ScrollView
import android.widget.TextView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale

/**
 * The new-tab start page, the Android twin of the iOS start page: a
 * Favorites / History segment on top, a four-column grid of favorite tiles,
 * and a history list folded by calendar day. Long-pressing a tile or a row
 * offers Copy URL / Open in New Tab / Delete. Built in code so the layout
 * stays self-contained; the host shows it while there is no open page.
 */
class StartPageView(context: Context) : FrameLayout(context) {

    /** Opens an address in the shell (same resolution path as the address bar). */
    var onOpen: ((String) -> Unit)? = null

    private enum class Section { Favorites, History }

    private var section = Section.Favorites
    private val collapsedDays = mutableSetOf<Long>()

    private val favoritesTab: TextView
    private val historyTab: TextView
    private val content: LinearLayout

    init {
        setBackgroundColor(Color.WHITE)
        val root = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
        addView(root, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))

        val track = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            background = rounded(TRACK, 23f)
            setPadding(dp(3), dp(3), dp(3), dp(3))
        }
        favoritesTab = segmentTab("Favorites")
        historyTab = segmentTab("History")
        track.addView(favoritesTab, LinearLayout.LayoutParams(0, dp(38), 1f))
        track.addView(historyTab, LinearLayout.LayoutParams(0, dp(38), 1f))
        root.addView(
            track,
            LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT).apply {
                setMargins(dp(16), dp(12), dp(16), dp(8))
            },
        )

        val scroll = ScrollView(context).apply {
            isFillViewport = true
        }
        content = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            // The bar now floats over the page, so the list keeps clear of it.
            setPadding(dp(16), dp(8), dp(16), dp(96))
        }
        scroll.addView(content, FrameLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT))
        root.addView(scroll, LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, 0, 1f))

        favoritesTab.setOnClickListener { select(Section.Favorites) }
        historyTab.setOnClickListener { select(Section.History) }

        // The host draws edge-to-edge, so the start page keeps the segment
        // clear of the status bar itself.
        ViewCompat.setOnApplyWindowInsetsListener(this) { view, insets ->
            val top = insets.getInsets(WindowInsetsCompat.Type.statusBars()).top
            view.setPadding(0, top, 0, 0)
            insets
        }
        ViewCompat.requestApplyInsets(this)

        refresh()
    }

    fun showFavorites() {
        select(Section.Favorites)
    }

    fun showHistory() {
        select(Section.History)
    }

    fun refresh() {
        updateSegment()
        content.removeAllViews()
        when (section) {
            Section.Favorites -> buildFavorites()
            Section.History -> buildHistory()
        }
    }

    private fun select(target: Section) {
        if (section == target) return
        section = target
        refresh()
    }

    private fun segmentTab(title: String): TextView = TextView(context).apply {
        text = title
        gravity = Gravity.CENTER
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
        setOnClickListener { }
    }

    private fun updateSegment() {
        listOf(
            favoritesTab to Section.Favorites,
            historyTab to Section.History,
        ).forEach { (tab, candidate) ->
            val selected = section == candidate
            tab.typeface = Typeface.create(Typeface.DEFAULT, if (selected) Typeface.BOLD else Typeface.NORMAL)
            tab.setTextColor(if (selected) LABEL else SECONDARY)
            tab.background = if (selected) selectedPlate() else null
        }
    }

    private fun selectedPlate(): GradientDrawable = GradientDrawable().apply {
        shape = GradientDrawable.RECTANGLE
        cornerRadius = dp(19).toFloat()
        setColor(Color.WHITE)
        setStroke(dp(1), Color.parseColor("#E5E5EA"))
    }

    // MARK: - Favorites

    private fun buildFavorites() {
        val favorites = FavoriteStore.all()
        if (favorites.isEmpty()) {
            content.addView(emptyState("Enter a URL to get started", "Your favorites and recent history will appear here"))
            return
        }
        val columns = 4
        var row: LinearLayout? = null
        favorites.forEachIndexed { index, favorite ->
            if (index % columns == 0) {
                if (row != null) (row!!.layoutParams as LinearLayout.LayoutParams).bottomMargin = dp(18)
                row = LinearLayout(context).apply { orientation = LinearLayout.HORIZONTAL }
                content.addView(row, LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT))
            }
            row!!.addView(
                favoriteTile(favorite),
                LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f).apply { marginStart = if (index % columns == 0) 0 else dp(8) },
            )
        }
        val remainder = favorites.size % columns
        if (remainder != 0) {
            repeat(columns - remainder) {
                row!!.addView(View(context), LinearLayout.LayoutParams(0, dp(1), 1f))
            }
        }
    }

    private fun favoriteTile(favorite: FavoriteStore.Favorite): View {
        val title = favorite.title.ifEmpty { favorite.address }
        val cell = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
        }
        val icon = ImageView(context).apply { visibility = View.GONE }
        val letter = TextView(context).apply {
            text = title.take(1).uppercase()
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 22f)
            setTextColor(LABEL)
            gravity = Gravity.CENTER
        }
        val plate = FrameLayout(context).apply {
            background = rounded(PLATE, 14f)
        }
        plate.addView(icon, LayoutParams(dp(38), dp(38), Gravity.CENTER))
        plate.addView(letter, LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT, Gravity.CENTER))
        cell.addView(plate, LinearLayout.LayoutParams(dp(60), dp(60)))

        val name = TextView(context).apply {
            text = title
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            setTextColor(LABEL)
            gravity = Gravity.CENTER
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            setPadding(0, dp(6), 0, 0)
        }
        cell.addView(name, LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT))

        val target = favorite.address
        FaviconLoader.load(target) { bitmap ->
            if (bitmap == null) return@load
            icon.setImageBitmap(bitmap)
            icon.visibility = View.VISIBLE
            letter.visibility = View.GONE
            // Artwork with its own background keeps it; a transparent icon
            // keeps the light plate behind it.
            if (!FaviconLoader.hasTransparentBackground(bitmap)) {
                plate.background = null
            }
        }

        cell.setOnClickListener { onOpen?.invoke(target) }
        cell.setOnLongClickListener {
            showItemMenu(it, target) { FavoriteStore.remove(target) }
            true
        }
        return cell
    }

    // MARK: - History

    private fun buildHistory() {
        val history = HistoryStore.all()
        if (history.isEmpty()) {
            content.addView(emptyState("No history yet", "Pages you visit will appear here"))
            return
        }
        val groups = history.groupBy { dayStart(it.visitedAt) }.toSortedMap(reverseOrder())
        groups.forEach { (day, entries) ->
            val title = TextView(context).apply {
                text = dayTitle(day)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
                setTypeface(Typeface.DEFAULT, Typeface.BOLD)
                setTextColor(SECONDARY)
            }
            val chevron = TextView(context).apply {
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
                setTextColor(SECONDARY)
            }
            val header = LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(0, dp(10), 0, dp(6))
            }
            header.addView(title, LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f))
            header.addView(chevron)
            content.addView(header)

            val rows = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
            entries.forEach { entry -> rows.addView(historyRow(entry)) }
            content.addView(rows)

            val render = {
                val collapsed = collapsedDays.contains(day)
                rows.visibility = if (collapsed) View.GONE else View.VISIBLE
                chevron.text = if (collapsed) "▸" else "▾"
            }
            render()
            header.setOnClickListener {
                if (collapsedDays.contains(day)) {
                    collapsedDays.remove(day)
                } else {
                    collapsedDays.add(day)
                }
                render()
            }
        }
    }

    private fun historyRow(entry: HistoryStore.Entry): View {
        val row = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            minimumHeight = dp(56)
            setPadding(0, dp(4), 0, dp(4))
        }
        val icon = ImageView(context).apply { visibility = View.GONE }
        val letter = TextView(context).apply {
            text = (hostOf(entry.address) ?: entry.address).take(1).uppercase()
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f)
            setTextColor(LABEL)
            gravity = Gravity.CENTER
        }
        val plate = FrameLayout(context).apply { background = rounded(PLATE, 10f) }
        plate.addView(icon, LayoutParams(dp(26), dp(26), Gravity.CENTER))
        plate.addView(letter, LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT, Gravity.CENTER))
        row.addView(plate, LinearLayout.LayoutParams(dp(40), dp(40)))

        val textColumn = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
        }
        val titleText = entry.title.trim().ifEmpty { hostOf(entry.address) ?: entry.address }
        val title = TextView(context).apply {
            text = titleText
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            setTypeface(Typeface.DEFAULT, Typeface.BOLD)
            setTextColor(Color.parseColor("#3A3A3C"))
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }
        val address = TextView(context).apply {
            text = entry.address
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setTextColor(URL_SECONDARY)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.MIDDLE
        }
        textColumn.addView(title)
        textColumn.addView(
            address,
            LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT).apply {
                topMargin = dp(2)
            },
        )
        row.addView(
            textColumn,
            LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f).apply { marginStart = dp(10) },
        )

        val target = entry.address
        FaviconLoader.load(target) { bitmap ->
            if (bitmap == null) return@load
            icon.setImageBitmap(bitmap)
            icon.visibility = View.VISIBLE
            letter.visibility = View.GONE
            if (!FaviconLoader.hasTransparentBackground(bitmap)) {
                plate.background = null
            }
        }

        row.setOnClickListener { onOpen?.invoke(target) }
        row.setOnLongClickListener {
            showItemMenu(it, target) { HistoryStore.remove(target) }
            true
        }
        return row
    }

    private fun showItemMenu(anchor: View, address: String, delete: () -> Unit) {
        val popup = PopupMenu(context, anchor)
        popup.menu.add(0, MENU_COPY, 0, "Copy URL")
        popup.menu.add(0, MENU_OPEN, 1, "Open in New Tab")
        popup.menu.add(0, MENU_DELETE, 2, "Delete")
        popup.setOnMenuItemClickListener { item ->
            when (item.itemId) {
                MENU_COPY -> {
                    val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                    clipboard.setPrimaryClip(ClipData.newPlainText("url", address))
                }
                MENU_OPEN -> onOpen?.invoke(address)
                MENU_DELETE -> {
                    delete()
                    refresh()
                }
            }
            true
        }
        popup.show()
    }

    // MARK: - Helpers

    private fun emptyState(title: String, subtitle: String): View {
        val box = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(0, dp(90), 0, 0)
        }
        val globe = TextView(context).apply {
            text = "🌐"
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 56f)
            alpha = 0.3f
            gravity = Gravity.CENTER
        }
        box.addView(globe)
        val heading = TextView(context).apply {
            text = title
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
            setTextColor(SECONDARY)
            gravity = Gravity.CENTER
            setPadding(0, dp(14), 0, dp(6))
        }
        box.addView(heading)
        val caption = TextView(context).apply {
            text = subtitle
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            setTextColor(SECONDARY)
            alpha = 0.75f
            gravity = Gravity.CENTER
        }
        box.addView(caption)
        return box
    }

    private fun dayStart(time: Long): Long {
        val calendar = Calendar.getInstance().apply {
            timeInMillis = time
            set(Calendar.HOUR_OF_DAY, 0)
            set(Calendar.MINUTE, 0)
            set(Calendar.SECOND, 0)
            set(Calendar.MILLISECOND, 0)
        }
        return calendar.timeInMillis
    }

    private fun dayTitle(day: Long): String {
        val today = dayStart(System.currentTimeMillis())
        if (day == today) return "Today"
        val yesterday = Calendar.getInstance().apply {
            timeInMillis = today
            add(Calendar.DAY_OF_YEAR, -1)
        }.timeInMillis
        if (day == yesterday) return "Yesterday"
        return SimpleDateFormat("MMM d, yyyy", Locale.getDefault()).format(Date(day))
    }

    private fun hostOf(address: String): String? =
        runCatching { Uri.parse(address).host?.takeIf { it.isNotEmpty() } }.getOrNull()

    private fun dp(value: Int): Int =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, value.toFloat(), resources.displayMetrics).toInt()

    private fun rounded(color: Int, radiusDp: Float): GradientDrawable = GradientDrawable().apply {
        shape = GradientDrawable.RECTANGLE
        cornerRadius = dp(radiusDp.toInt()).toFloat()
        setColor(color)
    }

    private companion object {
        val LABEL = Color.parseColor("#1D1D1F")
        val SECONDARY = Color.parseColor("#8A8A8E")
        val URL_SECONDARY = Color.parseColor("#636366")
        val PLATE = Color.parseColor("#E5E5EA")
        val TRACK = Color.parseColor("#EFEFF4")
        const val MENU_COPY = 1
        const val MENU_OPEN = 2
        const val MENU_DELETE = 3
    }
}
