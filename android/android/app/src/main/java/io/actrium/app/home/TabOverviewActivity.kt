package io.actrium.app.home

import android.graphics.Color
import android.os.Bundle
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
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

/** Safari-style tab overview: a grid of the open guest tabs with a trailing
 *  "+" card that starts a fresh tab, plus a bottom bar for creating tabs and
 *  switching between the recent and favorites sections.
 *
 *  The grid is driven by [GuestTabStore]; HomeActivity applies the changes
 *  (tab switches, closes, renderer teardown) when it resumes. */
class TabOverviewActivity : AppCompatActivity() {

    private lateinit var binding: ActivityTabOverviewBinding
    private val adapter = TabOverviewAdapter(
        onSelectTab = ::onSelectTab,
        onCloseTab = ::onCloseTab,
        onNewTab = ::onNewTab,
    )

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        binding = ActivityTabOverviewBinding.inflate(layoutInflater)
        setContentView(binding.root)
        configureSystemBars()

        binding.rvTabs.layoutManager = GridLayoutManager(this, SPAN_COUNT)
        binding.rvTabs.adapter = adapter

        binding.btnDone.setOnClickListener { finish() }
        binding.btnNewTab.setOnClickListener { onNewTab() }
        binding.btnSearch.setOnClickListener {
            AppLog.i(TAG) { "TODO: tab search" }
        }
        binding.btnMore.setOnClickListener {
            AppLog.i(TAG) { "TODO: tab overview menu" }
        }
        binding.tvRecent.setOnClickListener { selectSection(recent = true) }
        binding.tvFavorites.setOnClickListener { selectSection(recent = false) }
    }

    override fun onResume() {
        super.onResume()
        adapter.submit(GuestTabStore.tabs())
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

    private fun selectSection(recent: Boolean) {
        binding.tvRecent.setBackgroundResource(
            if (recent) R.drawable.bg_tab_overview_segment_selected else 0
        )
        binding.tvRecent.setTextColor(if (recent) COLOR_SELECTED else COLOR_UNSELECTED)
        binding.tvFavorites.setBackgroundResource(
            if (recent) 0 else R.drawable.bg_tab_overview_segment_selected
        )
        binding.tvFavorites.setTextColor(if (recent) COLOR_UNSELECTED else COLOR_SELECTED)
        AppLog.i(TAG) { "TODO: show ${if (recent) "recently visited" else "favorites"} section" }
    }

    /** Tapping a card makes it the active tab; HomeActivity shows it on resume. */
    private fun onSelectTab(tabId: String) {
        GuestTabStore.setActive(tabId)
        finish()
    }

    private fun onCloseTab(tabId: String) {
        GuestTabStore.close(tabId)
        adapter.submit(GuestTabStore.tabs())
    }

    /** The trailing "+" card and the bottom button both start a fresh tab:
     *  a null active tab tells HomeActivity to show a blank content area. */
    private fun onNewTab() {
        GuestTabStore.setActive(null)
        finish()
    }

    /** Items are the open tabs plus one trailing add card. */
    private class TabOverviewAdapter(
        private val onSelectTab: (String) -> Unit,
        private val onCloseTab: (String) -> Unit,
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
                itemBinding.btnClose.setOnClickListener {
                    tabs.getOrNull(adapterPosition)?.let { onCloseTab(it.tabId) }
                }
            }

            fun bind(tab: GuestTabStore.GuestTab) {
                itemBinding.tvTitle.text = tab.title
                // Real guest content captured by HomeActivity before opening
                // the overview; tabs without one (restored from disk, never
                // shown) keep the dark placeholder card.
                val snapshot = GuestTabStore.snapshot(tab.tabId)
                if (snapshot != null) {
                    itemBinding.ivSnapshot.setImageBitmap(snapshot)
                    itemBinding.ivSnapshot.visibility = View.VISIBLE
                } else {
                    itemBinding.ivSnapshot.setImageDrawable(null)
                    itemBinding.ivSnapshot.visibility = View.GONE
                }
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
    }
}
