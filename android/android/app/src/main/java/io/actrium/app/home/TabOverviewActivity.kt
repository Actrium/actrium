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

/** Safari-style tab overview. Two sections share the grid:
 *
 *  - Recently visited: the open guest tabs plus a trailing "+" card.
 *  - Favorites: address-bar-starred addresses (macOS bookmark model — one
 *    entry per address, toggle by address), same card style, no "+" card.
 *    Tapping a card has HomeActivity open the address; the close button
 *    removes the favorite.
 *
 *  HomeActivity applies tab changes when it resumes. */
class TabOverviewActivity : AppCompatActivity() {

    private lateinit var binding: ActivityTabOverviewBinding
    private lateinit var tabAdapter: TabOverviewAdapter
    private val favoriteAdapter = FavoriteAdapter(::onOpenFavorite, ::onRemoveFavorite)
    private val favoritesListener: () -> Unit = {
        if (showingFavorites) refreshCurrentSection()
    }
    private var showingFavorites = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        FavoriteStore.init(applicationContext)
        FavoriteStore.addListener(favoritesListener)
        binding = ActivityTabOverviewBinding.inflate(layoutInflater)
        setContentView(binding.root)
        configureSystemBars()

        tabAdapter = TabOverviewAdapter(
            onSelectTab = ::onSelectTab,
            onCloseTab = ::onCloseTab,
            onNewTab = ::onNewTab,
        )
        binding.rvTabs.layoutManager = GridLayoutManager(this, SPAN_COUNT)
        binding.rvTabs.adapter = tabAdapter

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
        selectSection(recent = true)
    }

    override fun onResume() {
        super.onResume()
        refreshCurrentSection()
    }

    override fun onDestroy() {
        FavoriteStore.removeListener(favoritesListener)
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

    private fun selectSection(recent: Boolean) {
        showingFavorites = !recent
        binding.tvRecent.setBackgroundResource(
            if (recent) R.drawable.bg_tab_overview_segment_selected else 0
        )
        binding.tvRecent.setTextColor(if (recent) COLOR_SELECTED else COLOR_UNSELECTED)
        binding.tvFavorites.setBackgroundResource(
            if (recent) 0 else R.drawable.bg_tab_overview_segment_selected
        )
        binding.tvFavorites.setTextColor(if (recent) COLOR_UNSELECTED else COLOR_SELECTED)
        binding.btnNewTab.visibility = if (recent) View.VISIBLE else View.GONE
        binding.rvTabs.adapter = if (recent) tabAdapter else favoriteAdapter
        refreshCurrentSection()
    }

    private fun refreshCurrentSection() {
        if (showingFavorites) {
            favoriteAdapter.submit(FavoriteStore.all())
        } else {
            tabAdapter.submit(GuestTabStore.tabs())
        }
    }

    /** Tapping a card makes it the active tab; HomeActivity shows it on resume. */
    private fun onSelectTab(tabId: String) {
        GuestTabStore.setActive(tabId)
        finish()
    }

    private fun onCloseTab(tabId: String) {
        GuestTabStore.close(tabId)
        refreshCurrentSection()
    }

    /** The trailing "+" card and the bottom button both start a fresh tab:
     *  a null active tab tells HomeActivity to show a blank content area. */
    private fun onNewTab() {
        GuestTabStore.setActive(null)
        finish()
    }

    /** A favorite opens its address in a tab; an open one reuses its tab. */
    private fun onOpenFavorite(address: String) {
        GuestTabStore.requestOpen(address)
        finish()
    }

    private fun onRemoveFavorite(address: String) {
        FavoriteStore.remove(address)
        refreshCurrentSection()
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

    /** The favorites grid: same card style as tabs, no trailing add card. */
    private class FavoriteAdapter(
        private val onOpen: (String) -> Unit,
        private val onRemove: (String) -> Unit,
    ) : RecyclerView.Adapter<FavoriteAdapter.FavoriteViewHolder>() {

        private val items = mutableListOf<FavoriteStore.Favorite>()

        fun submit(newItems: List<FavoriteStore.Favorite>) {
            items.clear()
            items.addAll(newItems)
            notifyDataSetChanged()
        }

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): FavoriteViewHolder {
            return FavoriteViewHolder(
                ItemTabOverviewBinding.inflate(LayoutInflater.from(parent.context), parent, false),
            )
        }

        override fun onBindViewHolder(holder: FavoriteViewHolder, position: Int) {
            holder.bind(items[position])
        }

        override fun getItemCount(): Int = items.size

        inner class FavoriteViewHolder(
            private val itemBinding: ItemTabOverviewBinding,
        ) : RecyclerView.ViewHolder(itemBinding.root) {

            init {
                itemBinding.cardThumbnail.setOnClickListener {
                    items.getOrNull(adapterPosition)?.let { onOpen(it.address) }
                }
                itemBinding.btnClose.setOnClickListener {
                    items.getOrNull(adapterPosition)?.let { onRemove(it.address) }
                }
            }

            fun bind(favorite: FavoriteStore.Favorite) {
                itemBinding.tvTitle.text = favorite.title
                itemBinding.bindSnapshot(favorite.address)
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
