package io.actrium.app.home

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.provider.Settings
import android.text.InputType
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.PopupWindow
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import io.actrium.app.R
import io.actrium.app.core.log.AppLog
import io.actrium.app.databinding.ActivityTabOverviewBinding
import io.actrium.app.databinding.ItemTabOverviewAddBinding
import io.actrium.app.databinding.ItemTabOverviewBinding

/** Safari-style tab overview with tab groups.
 *
 *  - Bottom segment switches between tab groups (default: a single "Tabs"
 *    group). Adding groups lets the user switch and scroll horizontally when
 *    there are many groups.
 *  - Top-right more menu provides group creation, bulk tab actions, and quick
 *    navigation to Favorites, History, and the system app settings page.
 *  - Long-pressing a tab card opens a context menu for link/tab actions and
 *    moving the tab into a new or existing group.
 *
 *  HomeActivity applies tab changes when it resumes. */
class TabOverviewActivity : AppCompatActivity() {

    private lateinit var binding: ActivityTabOverviewBinding
    private lateinit var tabAdapter: TabOverviewAdapter

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        FavoriteStore.init(applicationContext)
        binding = ActivityTabOverviewBinding.inflate(layoutInflater)
        setContentView(binding.root)
        configureSystemBars()

        tabAdapter = TabOverviewAdapter(
            onSelectTab = ::onSelectTab,
            onCloseTab = ::onCloseTab,
            onLongPressTab = ::showTabContextMenu,
            onNewTab = ::onNewTab,
        )
        binding.rvTabs.layoutManager = GridLayoutManager(this, SPAN_COUNT)
        binding.rvTabs.adapter = tabAdapter

        binding.btnDone.setOnClickListener { finish() }
        binding.btnNewTab.setOnClickListener { onNewTab() }
        binding.btnSearch.setOnClickListener {
            AppLog.i(TAG) { "TODO: tab search" }
        }
        binding.btnMore.setOnClickListener { showMoreMenu(it) }

        refreshGroupsAndTabs()
    }

    override fun onResume() {
        super.onResume()
        refreshGroupsAndTabs()
    }

    override fun onDestroy() {
        super.onDestroy()
    }

    /** The page is light; keep system bars readable and pad for them. */
    private fun configureSystemBars() {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        window.statusBarColor = Color.WHITE
        window.navigationBarColor = Color.WHITE
        WindowInsetsControllerCompat(window, window.decorView).apply {
            isAppearanceLightStatusBars = true
            isAppearanceLightNavigationBars = true
        }
        ViewCompat.setOnApplyWindowInsetsListener(binding.root) { view, insets ->
            val systemBars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            view.setPadding(systemBars.left, systemBars.top, systemBars.right, systemBars.bottom)
            insets
        }
    }

    private fun refreshGroupsAndTabs() {
        val groups = GuestTabStore.groups()
        val activeGroupId = GuestTabStore.activeGroupId
        binding.llGroups.removeAllViews()
        var selectedView: View? = null

        for (group in groups) {
            val isSelected = group.id == activeGroupId
            val pill = TextView(this).apply {
                text = group.name
                gravity = Gravity.CENTER
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
                setTextColor(if (isSelected) COLOR_SELECTED else COLOR_UNSELECTED)
                setBackgroundResource(if (isSelected) R.drawable.bg_tab_overview_segment_selected else 0)
                setPadding(dp(16), 0, dp(16), 0)
                minWidth = dp(72)
                setOnClickListener {
                    if (GuestTabStore.activeGroupId != group.id) {
                        GuestTabStore.setActiveGroup(group.id)
                        refreshGroupsAndTabs()
                    }
                }
            }
            binding.llGroups.addView(
                pill,
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            if (isSelected) selectedView = pill
        }

        selectedView?.let { target ->
            binding.hsvGroups.post {
                val scrollX = (target.left - (binding.hsvGroups.width - target.width) / 2).coerceAtLeast(0)
                binding.hsvGroups.smoothScrollTo(scrollX, 0)
            }
        }

        tabAdapter.submit(GuestTabStore.tabsInGroup(activeGroupId))
    }

    private fun showMoreMenu(anchor: View) {
        val menu = createMenuContainer()
        var popup: PopupWindow? = null

        menu.addView(menuRow("New Tab Group") {
            popup?.dismiss()
            showNewGroupDialog { group ->
                GuestTabStore.setActiveGroup(group.id)
                refreshGroupsAndTabs()
            }
        })
        menu.addView(menuDivider())
        menu.addView(menuRow("Copy All URLs") {
            popup?.dismiss()
            val urls = GuestTabStore.tabsInGroup(GuestTabStore.activeGroupId)
                .map { it.address }
                .filter { it.isNotBlank() }
            if (urls.isEmpty()) {
                Toast.makeText(this, "No URLs to copy", Toast.LENGTH_SHORT).show()
            } else {
                copyToClipboard(urls.joinToString("\n"))
                Toast.makeText(this, "Copied ${urls.size} URL(s)", Toast.LENGTH_SHORT).show()
            }
        })
        menu.addView(menuRow("Bookmark All Tabs") {
            popup?.dismiss()
            val tabs = GuestTabStore.tabsInGroup(GuestTabStore.activeGroupId)
            var added = 0
            for (tab in tabs) {
                if (tab.address.isNotBlank()) {
                    FavoriteStore.add(tab.title.ifBlank { tab.address }, tab.address)
                    added++
                }
            }
            val msg = if (added > 0) "Bookmarked $added tab(s)" else "No tabs to bookmark"
            Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
        })
        menu.addView(menuDivider())
        menu.addView(menuRow("Favorites") {
            popup?.dismiss()
            GuestTabStore.requestStartPage(GuestTabStore.StartPageSection.FAVORITES)
            finish()
        })
        menu.addView(menuRow("History") {
            popup?.dismiss()
            GuestTabStore.requestStartPage(GuestTabStore.StartPageSection.HISTORY)
            finish()
        })
        menu.addView(menuRow("Settings") {
            popup?.dismiss()
            openSystemAppSettings()
        })

        popup = showPopupMenu(menu, anchor, alignEnd = true)
    }

    private fun showTabContextMenu(tab: GuestTabStore.GuestTab, anchor: View) {
        val menu = createMenuContainer()
        var popup: PopupWindow? = null

        menu.addView(menuRow("Copy Link") {
            popup?.dismiss()
            copyToClipboard(tab.address)
            Toast.makeText(this, "Link copied", Toast.LENGTH_SHORT).show()
        })
        menu.addView(menuRow("Open in New Tab") {
            popup?.dismiss()
            GuestTabStore.requestOpenInNewTab(tab.address)
            finish()
        })
        menu.addView(menuRow("Duplicate Tab") {
            popup?.dismiss()
            GuestTabStore.duplicateTab(tab.tabId)
            refreshGroupsAndTabs()
        })
        menu.addView(menuRow("Close Tab", textColor = COLOR_DESTRUCTIVE) {
            popup?.dismiss()
            onCloseTab(tab.tabId)
        })
        menu.addView(menuDivider())
        menu.addView(menuRow("Add to New Tab Group") {
            popup?.dismiss()
            showNewGroupDialog { group ->
                GuestTabStore.moveTabToGroup(tab.tabId, group.id)
                refreshGroupsAndTabs()
            }
        })
        for (group in GuestTabStore.groups()) {
            if (group.id == tab.groupId) continue
            menu.addView(menuRow("Add to ${group.name}") {
                popup?.dismiss()
                GuestTabStore.moveTabToGroup(tab.tabId, group.id)
                refreshGroupsAndTabs()
            })
        }

        popup = showPopupMenu(menu, anchor, alignEnd = false)
    }

    private fun showNewGroupDialog(onCreated: (GuestTabStore.TabGroup) -> Unit) {
        val input = EditText(this).apply {
            hint = "Tab group name"
            inputType = InputType.TYPE_CLASS_TEXT
            maxLines = 1
        }
        val container = FrameLayout(this).apply {
            setPadding(dp(20), dp(12), dp(20), 0)
            addView(
                input,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ),
            )
        }
        AlertDialog.Builder(this)
            .setTitle("New Tab Group")
            .setView(container)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Add") { _, _ ->
                val name = input.text.toString().trim()
                if (name.isNotEmpty()) {
                    val group = GuestTabStore.addGroup(name)
                    onCreated(group)
                }
            }
            .show()
    }

    /** Settings jumps straight to this app's page in the system Settings app
     *  instead of showing an in-app version dialog. The overview closes first
     *  so returning from Settings lands back on the browser, like iOS. */
    private fun openSystemAppSettings() {
        val intent = Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.fromParts("package", packageName, null),
        )
        val opened = runCatching { startActivity(intent) }.isSuccess
        if (opened) {
            finish()
        } else {
            Toast.makeText(this, "Couldn't open app settings", Toast.LENGTH_SHORT).show()
        }
    }

    private fun createMenuContainer(): LinearLayout = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        background = GradientDrawable().apply {
            setColor(Color.WHITE)
            cornerRadius = dp(14).toFloat()
        }
        elevation = dp(10).toFloat()
        setPadding(0, dp(4), 0, dp(4))
    }

    private fun menuRow(
        title: String,
        textColor: Int = COLOR_SELECTED,
        action: () -> Unit,
    ): TextView = TextView(this).apply {
        text = title
        gravity = Gravity.CENTER_VERTICAL
        maxLines = 1
        ellipsize = TextUtils.TruncateAt.END
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
        setTextColor(textColor)
        setPadding(dp(16), 0, dp(16), 0)
        layoutParams = LinearLayout.LayoutParams(dp(220), dp(44))
        setOnClickListener { action() }
    }

    private fun menuDivider(): View = View(this).apply {
        setBackgroundColor(COLOR_DIVIDER)
        layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(1)).apply {
            topMargin = dp(4)
            bottomMargin = dp(4)
        }
    }

    private fun showPopupMenu(menu: View, anchor: View, alignEnd: Boolean): PopupWindow {
        val window = PopupWindow(
            menu,
            ViewGroup.LayoutParams.WRAP_CONTENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
            true,
        ).apply {
            isOutsideTouchable = true
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            elevation = dp(10).toFloat()
        }
        menu.measure(
            View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED),
            View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED),
        )
        val xOff = if (alignEnd) anchor.width - menu.measuredWidth else 0
        window.showAsDropDown(anchor, xOff, dp(6))
        return window
    }

    private fun copyToClipboard(text: String) {
        val clipboard = getSystemService(CLIPBOARD_SERVICE) as ClipboardManager
        clipboard.setPrimaryClip(ClipData.newPlainText("url", text))
    }

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).toInt()

    /** Tapping a card makes it the active tab; HomeActivity shows it on resume. */
    private fun onSelectTab(tabId: String) {
        GuestTabStore.setActive(tabId)
        finish()
    }

    private fun onCloseTab(tabId: String) {
        GuestTabStore.close(tabId)
        refreshGroupsAndTabs()
    }

    /** The trailing "+" card and the bottom button both start a fresh tab:
     *  a null active tab tells HomeActivity to show a blank content area. */
    private fun onNewTab() {
        GuestTabStore.setActive(null)
        finish()
    }

    /** Items are the open tabs in the active group plus one trailing add card. */
    private class TabOverviewAdapter(
        private val onSelectTab: (String) -> Unit,
        private val onCloseTab: (String) -> Unit,
        private val onLongPressTab: (GuestTabStore.GuestTab, View) -> Unit,
        private val onNewTab: () -> Unit,
    ) : RecyclerView.Adapter<RecyclerView.ViewHolder>() {

        private val tabs = mutableListOf<GuestTabStore.GuestTab>()

        fun submit(newTabs: List<GuestTabStore.GuestTab>) {
            tabs.clear()
            tabs.addAll(newTabs)
            notifyDataSetChanged()
        }

        override fun getItemViewType(position: Int): Int =
            if (position < tabs.size) VIEW_TYPE_TAB else VIEW_TYPE_ADD

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): RecyclerView.ViewHolder {
            val inflater = LayoutInflater.from(parent.context)
            return if (viewType == VIEW_TYPE_ADD) {
                AddViewHolder(ItemTabOverviewAddBinding.inflate(inflater, parent, false))
            } else {
                TabViewHolder(ItemTabOverviewBinding.inflate(inflater, parent, false))
            }
        }

        override fun onBindViewHolder(holder: RecyclerView.ViewHolder, position: Int) {
            if (holder is TabViewHolder) holder.bind(tabs[position])
        }

        override fun getItemCount(): Int = tabs.size + 1

        inner class TabViewHolder(
            private val itemBinding: ItemTabOverviewBinding,
        ) : RecyclerView.ViewHolder(itemBinding.root) {

            init {
                itemBinding.cardThumbnail.setOnClickListener {
                    // adapterPosition is the only option on recyclerview 1.1.0
                    // (bindingAdapterPosition arrived in 1.2.0).
                    tabs.getOrNull(adapterPosition)?.let { onSelectTab(it.tabId) }
                }
                itemBinding.cardThumbnail.setOnLongClickListener { view ->
                    tabs.getOrNull(adapterPosition)?.let { tab ->
                        onLongPressTab(tab, view)
                        true
                    } ?: false
                }
                itemBinding.btnClose.setOnClickListener {
                    tabs.getOrNull(adapterPosition)?.let { onCloseTab(it.tabId) }
                }
            }

            fun bind(tab: GuestTabStore.GuestTab) {
                itemBinding.tvTitle.text = tab.title
                itemBinding.bindSnapshot(tab.address)
            }
        }

        inner class AddViewHolder(
            itemBinding: ItemTabOverviewAddBinding,
        ) : RecyclerView.ViewHolder(itemBinding.root) {

            init {
                itemBinding.root.setOnClickListener { onNewTab() }
            }
        }
    }

    private companion object {
        const val TAG = "TabOverviewActivity"
        const val SPAN_COUNT = 2
        const val VIEW_TYPE_TAB = 0
        const val VIEW_TYPE_ADD = 1
        const val COLOR_SELECTED = 0xFF1C1C1E.toInt()
        const val COLOR_UNSELECTED = 0xFF8E8E93.toInt()
        const val COLOR_DIVIDER = 0xFFE5E5EA.toInt()
        const val COLOR_DESTRUCTIVE = 0xFFFF3B30.toInt()
    }
}

/** Reuses a tab's live thumbnail when the card's address matches an open
 *  tab that has one; otherwise the dark placeholder card shows. */
private fun ItemTabOverviewBinding.bindSnapshot(address: String) {
    val tab = GuestTabStore.tabs().firstOrNull { it.address == address }
    val snapshot = tab?.let { GuestTabStore.snapshot(it.tabId) }
    if (snapshot != null) {
        ivSnapshot.setImageBitmap(snapshot)
        ivSnapshot.visibility = View.VISIBLE
    } else {
        ivSnapshot.setImageDrawable(null)
        ivSnapshot.visibility = View.GONE
    }
}
