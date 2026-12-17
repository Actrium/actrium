package io.actrium.app.home

import android.animation.ValueAnimator
import android.app.Dialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.provider.Settings
import android.text.Editable
import android.text.InputType
import android.text.TextUtils
import android.text.TextWatcher
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.LayoutInflater
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.view.animation.DecelerateInterpolator
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.PopupWindow
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import io.actrium.app.R
import io.actrium.app.databinding.ActivityTabOverviewBinding
import io.actrium.app.databinding.ItemTabOverviewBinding
import kotlin.math.abs

/** Safari-style tab overview with tab groups.
 *
 *  - Bottom segment switches between tab groups. The default group stays
 *    first and is labeled with its tab count ("3 Tabs"), one group fills the
 *    segment, and two groups are shown at a time (scrollable when there are
 *    more). Long-pressing a group tab expands
 *    it across the bar, hides the side actions, and lets a held drag scrub
 *    through the groups.
 *  - Top-right more menu provides group creation, bulk tab actions, and the
 *    system app settings page. The top-left search control expands into an
 *    inline input that filters the visible tabs by title or address.
 *  - Long-pressing a tab card opens a context menu for link/tab actions and
 *    moving the tab into a new or existing group.
 *
 *  HomeActivity applies tab changes when it resumes. */
class TabOverviewActivity : AppCompatActivity() {

    private lateinit var binding: ActivityTabOverviewBinding
    private lateinit var tabAdapter: TabOverviewAdapter
    private var searchActive = false
    private var searchAnimator: ValueAnimator? = null

    private var isScrubbing = false
    private var scrubPill: TextView? = null
    private val scrubPills = mutableListOf<TextView>()
    private var scrubGroups: List<GuestTabStore.TabGroup> = emptyList()
    private var scrubGroupIndex = 0
    private var scrubLastX = 0f
    private var scrubAccum = 0f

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
        )
        binding.rvTabs.layoutManager = GridLayoutManager(this, SPAN_COUNT)
        binding.rvTabs.adapter = tabAdapter

        binding.btnDone.setOnClickListener { finish() }
        binding.btnNewTab.setOnClickListener { onNewTab() }
        binding.btnSearch.setOnClickListener { expandSearch() }
        binding.btnMore.setOnClickListener { showMoreMenu(it) }
        // Hardcoded like the iOS switcher's "No Results" literal.
        binding.tvNoResults.text = "No Results"
        binding.etSearch.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
            override fun afterTextChanged(s: Editable?) {
                if (searchActive) refreshGroupsAndTabs()
            }
        })
        binding.etSearch.setOnEditorActionListener { _, actionId, _ ->
            if (actionId == EditorInfo.IME_ACTION_SEARCH) {
                hideKeyboard()
                true
            } else {
                false
            }
        }
        binding.hsvGroups.addOnLayoutChangeListener { _, left, _, right, _, oldLeft, _, oldRight, _ ->
            if (!isScrubbing && (right - left) != (oldRight - oldLeft)) {
                refreshGroupsAndTabs()
            }
        }
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                when {
                    isScrubbing -> endGroupScrub()
                    searchActive -> collapseSearch()
                    else -> finish()
                }
            }
        })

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
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            // Keep IME lift on the root and pad the bottom bar by at least
            // systemBars.bottom so 3-button navigation never clips the buttons
            // while gesture navigation keeps the 24dp bottom inset.
            view.setPadding(systemBars.left, systemBars.top, systemBars.right, ime.bottom)
            binding.llBottomBar.setPadding(
                binding.llBottomBar.paddingLeft,
                binding.llBottomBar.paddingTop,
                binding.llBottomBar.paddingRight,
                maxOf(dp(24), systemBars.bottom),
            )
            insets
        }
    }

    private fun refreshGroupsAndTabs() {
        if (isScrubbing) {
            updateVisibleTabs()
            return
        }
        val groups = GuestTabStore.groups()
        val activeGroupId = GuestTabStore.activeGroupId
        binding.llGroups.removeAllViews()
        val viewport = groupViewportWidth(expanded = false)
        val visibleCount = minOf(2, groups.size).coerceAtLeast(1)
        val widths = groups.indices.map { groupPillWidth(it, viewport, visibleCount) }
        val listParams = binding.llGroups.layoutParams
        listParams.width = widths.sum()
        binding.llGroups.layoutParams = listParams
        var selectedView: View? = null

        groups.forEachIndexed { index, group ->
            val isSelected = group.id == activeGroupId
            val pill = createGroupPill(group, isSelected, widths[index])
            binding.llGroups.addView(
                pill,
                LinearLayout.LayoutParams(widths[index], ViewGroup.LayoutParams.MATCH_PARENT),
            )
            if (isSelected) selectedView = pill
        }

        selectedView?.let { target ->
            binding.hsvGroups.post { ensureGroupPillVisible(target) }
        }
        updateVisibleTabs()
    }

    /** Splits the capsule's inner width evenly across the visible tabs while
     *  distributing the pixel remainder so the capsule padding stays equal. */
    private fun groupPillWidth(index: Int, viewport: Int, visibleCount: Int): Int {
        if (visibleCount <= 1) return viewport
        val base = viewport / visibleCount
        val extra = viewport % visibleCount
        return base + if (index % visibleCount < extra) 1 else 0
    }

    private fun groupViewportWidth(expanded: Boolean): Int {
        val barWidth = if (binding.llBottomBar.width > 0) {
            binding.llBottomBar.width
        } else {
            resources.displayMetrics.widthPixels
        }
        val barPadding = binding.llBottomBar.paddingLeft + binding.llBottomBar.paddingRight
        val segmentPadding = binding.hsvGroups.paddingLeft + binding.hsvGroups.paddingRight
        val sideSpace = if (expanded) {
            0
        } else {
            val leftWidth = binding.btnNewTab.width.takeIf { it > 0 }
                ?: binding.btnNewTab.layoutParams.width.takeIf { it > 0 }
                ?: dp(44)
            val rightWidth = binding.btnDone.width.takeIf { it > 0 }
                ?: binding.btnDone.layoutParams.width.takeIf { it > 0 }
                ?: dp(44)
            val switcherMargins = (binding.flGroupSwitcher.layoutParams as? ViewGroup.MarginLayoutParams)
                ?.let { it.marginStart + it.marginEnd }
                ?: (dp(12) * 2)
            leftWidth + rightWidth + switcherMargins
        }
        return (barWidth - barPadding - sideSpace - segmentPadding).coerceAtLeast(dp(44))
    }

    private fun groupTitle(group: GuestTabStore.TabGroup): String =
        if (group.id == GuestTabStore.DEFAULT_GROUP_ID) {
            getString(R.string.tab_overview_no_group)
        } else {
            group.name
        }

    /** The default group has no user-given name, so its pill shows how many
     *  tabs it holds (Safari-style "2 Tabs") and stays live as tabs change. */
    private fun groupPillLabel(group: GuestTabStore.TabGroup): String {
        if (group.id != GuestTabStore.DEFAULT_GROUP_ID) return group.name
        val count = GuestTabStore.tabsInGroup(group.id).size
        return if (count == 1) "1 Tab" else "$count Tabs"
    }

    private fun styleGroupPill(pill: TextView, selected: Boolean) {
        pill.setTextColor(if (selected) COLOR_SELECTED else COLOR_UNSELECTED)
        pill.setBackgroundResource(
            if (selected) R.drawable.bg_tab_overview_segment_selected else 0,
        )
    }

    private fun createGroupPill(
        group: GuestTabStore.TabGroup,
        selected: Boolean,
        width: Int,
    ): TextView {
        val pill = TextView(this).apply {
            text = groupPillLabel(group)
            gravity = Gravity.CENTER
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            setPadding(dp(8), 0, dp(8), 0)
        }
        styleGroupPill(pill, selected)
        pill.setOnClickListener { selectGroup(group.id) }
        pill.setOnTouchListener(createGroupPillTouchListener(group.id))
        return pill.apply {
            layoutParams = LinearLayout.LayoutParams(width, ViewGroup.LayoutParams.MATCH_PARENT)
        }
    }

    private fun selectGroup(groupId: String) {
        if (GuestTabStore.activeGroupId != groupId) {
            GuestTabStore.setActiveGroup(groupId)
        }
        refreshGroupsAndTabs()
    }

    private fun ensureGroupPillVisible(target: View) {
        if (isScrubbing) return
        val viewport = binding.hsvGroups.width - binding.hsvGroups.paddingLeft - binding.hsvGroups.paddingRight
        if (viewport <= 0) return
        val scrollX = binding.hsvGroups.scrollX
        val targetScroll = when {
            target.left < scrollX -> target.left
            target.right > scrollX + viewport -> target.right - viewport
            else -> null
        } ?: return
        binding.hsvGroups.smoothScrollTo(targetScroll.coerceAtLeast(0), 0)
    }

    private fun createGroupPillTouchListener(groupId: String): View.OnTouchListener {
        val slop = ViewConfiguration.get(this).scaledTouchSlop
        val longPressTimeout = ViewConfiguration.getLongPressTimeout().toLong()
        return object : View.OnTouchListener {
            private var downX = 0f
            private var longPressed = false
            private var pressRunnable: Runnable? = null

            override fun onTouch(v: View, event: MotionEvent): Boolean {
                val rawX = event.rawX
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN -> {
                        downX = rawX
                        longPressed = false
                        val runnable = Runnable {
                            longPressed = true
                            v.parent?.requestDisallowInterceptTouchEvent(true)
                            startGroupScrub(groupId, v as TextView, downX)
                        }
                        pressRunnable = runnable
                        v.postDelayed(runnable, longPressTimeout)
                        v.isPressed = true
                    }
                    MotionEvent.ACTION_MOVE -> {
                        if (longPressed) {
                            onGroupScrubMove(rawX)
                        } else if (abs(rawX - downX) > slop) {
                            pressRunnable?.let(v::removeCallbacks)
                            pressRunnable = null
                        }
                    }
                    MotionEvent.ACTION_UP -> {
                        pressRunnable?.let(v::removeCallbacks)
                        pressRunnable = null
                        v.isPressed = false
                        if (longPressed) {
                            endGroupScrub()
                        } else if (abs(rawX - downX) <= slop) {
                            v.performClick()
                        }
                        v.parent?.requestDisallowInterceptTouchEvent(false)
                    }
                    MotionEvent.ACTION_CANCEL -> {
                        pressRunnable?.let(v::removeCallbacks)
                        pressRunnable = null
                        v.isPressed = false
                        if (longPressed) endGroupScrub()
                        v.parent?.requestDisallowInterceptTouchEvent(false)
                    }
                }
                return true
            }
        }
    }

    /** Long-press mode: keep the pressed pill attached, expand the switcher
     *  across the bar (showing up to three groups), hide the side actions and
     *  scrub through groups. */
    private fun startGroupScrub(groupId: String, pill: TextView, anchorX: Float) {
        val groups = GuestTabStore.groups()
        val index = groups.indexOfFirst { it.id == groupId }
        if (index < 0) return
        if (GuestTabStore.activeGroupId != groupId) {
            GuestTabStore.setActiveGroup(groupId)
        }
        isScrubbing = true
        scrubGroups = groups
        scrubGroupIndex = index
        scrubPill = pill
        scrubPills.clear()
        scrubLastX = anchorX
        scrubAccum = 0f
        binding.llBottomBar.minimumHeight = binding.llBottomBar.height
        binding.btnNewTab.visibility = View.GONE
        binding.btnDone.visibility = View.GONE
        val frameParams = binding.flGroupSwitcher.layoutParams as LinearLayout.LayoutParams
        frameParams.marginStart = 0
        frameParams.marginEnd = 0
        binding.flGroupSwitcher.layoutParams = frameParams
        val fullWidth = groupViewportWidth(expanded = true)
        val visibleCount = minOf(3, groups.size).coerceAtLeast(1)
        val widths = groups.indices.map { groupPillWidth(it, fullWidth, visibleCount) }
        for (i in binding.llGroups.childCount - 1 downTo 0) {
            val child = binding.llGroups.getChildAt(i)
            if (child !== pill) binding.llGroups.removeViewAt(i)
        }
        for (i in groups.indices) {
            val group = groups[i]
            val view: TextView = if (i == index) {
                pill.apply {
                    val params = layoutParams as LinearLayout.LayoutParams
                    params.width = widths[i]
                    params.height = ViewGroup.LayoutParams.MATCH_PARENT
                    layoutParams = params
                    text = groupPillLabel(group)
                }
            } else {
                createGroupPill(group, selected = false, width = widths[i]).apply {
                    setOnClickListener(null)
                    setOnTouchListener(null)
                    isClickable = false
                }
            }
            styleGroupPill(view, selected = i == index)
            when {
                i < index -> binding.llGroups.addView(view, i)
                i == index -> Unit
                else -> binding.llGroups.addView(view)
            }
            scrubPills.add(view)
        }
        val listParams = binding.llGroups.layoutParams
        listParams.width = widths.sum()
        binding.llGroups.layoutParams = listParams
        binding.hsvGroups.scrollTo(0, 0)
        updateVisibleTabs()
        binding.hsvGroups.post { ensureScrubSelectionVisible() }
    }

    private fun onGroupScrubMove(rawX: Float) {
        if (!isScrubbing) return
        val dx = rawX - scrubLastX
        scrubLastX = rawX
        scrubAccum += dx
        val threshold = dp(44).toFloat()
        while (abs(scrubAccum) >= threshold) {
            val direction = if (scrubAccum < 0f) 1 else -1
            scrubAccum += direction * threshold
            val next = scrubGroupIndex + direction
            if (next !in scrubGroups.indices) {
                scrubAccum = 0f
                break
            }
            val previous = scrubPills.getOrNull(scrubGroupIndex)
            scrubGroupIndex = next
            val group = scrubGroups[next]
            GuestTabStore.setActiveGroup(group.id)
            previous?.let { styleGroupPill(it, selected = false) }
            val selected = scrubPills.getOrNull(next)
            scrubPill = selected
            selected?.let { pill ->
                styleGroupPill(pill, selected = true)
                pill.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            }
            binding.hsvGroups.post { ensureScrubSelectionVisible() }
            updateVisibleTabs()
        }
    }

    private fun ensureScrubSelectionVisible() {
        if (!isScrubbing) return
        val target = scrubPills.getOrNull(scrubGroupIndex) ?: return
        val viewport = binding.hsvGroups.width - binding.hsvGroups.paddingLeft - binding.hsvGroups.paddingRight
        if (viewport <= 0) return
        val scrollX = binding.hsvGroups.scrollX
        val targetScroll = when {
            target.left < scrollX -> target.left
            target.right > scrollX + viewport -> target.right - viewport
            else -> null
        } ?: return
        binding.hsvGroups.scrollTo(targetScroll.coerceAtLeast(0), 0)
    }

    private fun endGroupScrub() {
        if (!isScrubbing) return
        isScrubbing = false
        scrubPill = null
        scrubPills.clear()
        binding.llBottomBar.minimumHeight = 0
        binding.btnNewTab.visibility = View.VISIBLE
        binding.btnDone.visibility = View.VISIBLE
        val frameParams = binding.flGroupSwitcher.layoutParams as LinearLayout.LayoutParams
        frameParams.marginStart = dp(12)
        frameParams.marginEnd = dp(12)
        binding.flGroupSwitcher.layoutParams = frameParams
        refreshGroupsAndTabs()
    }

    private fun updateVisibleTabs() {
        val tabs = GuestTabStore.tabsInGroup(GuestTabStore.activeGroupId)
        val query = if (searchActive) binding.etSearch.text?.toString()?.trim().orEmpty() else ""
        val visibleTabs = if (query.isEmpty()) {
            tabs
        } else {
            tabs.filter { tab ->
                tab.title.contains(query, ignoreCase = true) ||
                    tab.address.contains(query, ignoreCase = true)
            }
        }
        tabAdapter.submit(visibleTabs)
        updateEmptyStates(tabsEmpty = tabs.isEmpty(), noResults = query.isNotEmpty() && visibleTabs.isEmpty())
    }

    /** The group has no tabs at all: mirror the iOS switcher's "Apps will show
     *  here" page. A non-empty group with a query that matches nothing shows
     *  the search pane instead. */
    private fun updateEmptyStates(tabsEmpty: Boolean, noResults: Boolean) {
        binding.svEmptyTabs.visibility = if (tabsEmpty) View.VISIBLE else View.GONE
        binding.svNoResults.visibility =
            if (!tabsEmpty && noResults) View.VISIBLE else View.GONE
    }

    private fun expandSearch() {
        if (searchActive) return
        searchActive = true
        updateVisibleTabs()
        binding.etSearch.visibility = View.VISIBLE
        binding.etSearch.alpha = 0f
        binding.etSearch.animate().alpha(1f).setDuration(180).start()
        val topBar = binding.llTopBar
        val targetWidth = (
            topBar.width - topBar.paddingLeft - topBar.paddingRight -
                binding.btnMore.width - dp(8)
            ).coerceAtLeast(dp(44))
        animateSearchWidth(targetWidth) {
            if (!searchActive) return@animateSearchWidth
            binding.etSearch.requestFocus()
            val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
            imm.showSoftInput(binding.etSearch, InputMethodManager.SHOW_IMPLICIT)
        }
    }

    private fun collapseSearch() {
        if (!searchActive) return
        searchActive = false
        hideKeyboard()
        binding.etSearch.clearFocus()
        binding.etSearch.text = null
        binding.etSearch.animate().alpha(0f).setDuration(120).withEndAction {
            if (!searchActive) binding.etSearch.visibility = View.GONE
        }.start()
        animateSearchWidth(dp(44))
        refreshGroupsAndTabs()
    }

    private fun animateSearchWidth(targetWidth: Int, onEnd: (() -> Unit)? = null) {
        searchAnimator?.cancel()
        val params = binding.searchContainer.layoutParams
        val startWidth = if (params.width > 0) params.width else dp(44)
        searchAnimator = ValueAnimator.ofInt(startWidth, targetWidth).apply {
            duration = 180
            interpolator = DecelerateInterpolator()
            addUpdateListener { animator ->
                params.width = animator.animatedValue as Int
                binding.searchContainer.layoutParams = params
            }
            addListener(object : android.animation.AnimatorListenerAdapter() {
                override fun onAnimationEnd(animation: android.animation.Animator) {
                    onEnd?.invoke()
                }
            })
            start()
        }
    }

    private fun hideKeyboard() {
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        imm.hideSoftInputFromWindow(binding.etSearch.windowToken, 0)
        binding.etSearch.clearFocus()
    }

    private fun showMoreMenu(anchor: View) {
        val menu = createMenuContainer()
        var popup: PopupWindow? = null

        menu.addView(menuRow("Manage Tab Groups") {
            popup?.dismiss()
            showTabGroupManagerSheet()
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
                if (tab.address.isNotBlank() && FavoriteStore.canBookmark(tab.address)) {
                    FavoriteStore.add(tab.title.ifBlank { tab.address }, tab.address)
                    added++
                }
            }
            val msg = if (added > 0) "Bookmarked $added tab(s)" else "No tabs to bookmark"
            Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
        })
        menu.addView(menuDivider())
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
            menu.addView(menuRow("Add to ${groupTitle(group)}") {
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

    private fun showRenameGroupDialog(
        group: GuestTabStore.TabGroup,
        onRenamed: () -> Unit,
    ) {
        if (group.id == GuestTabStore.DEFAULT_GROUP_ID) return
        val input = EditText(this).apply {
            hint = "Tab group name"
            setText(group.name)
            setSelection(group.name.length)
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
            .setTitle("Rename Tab Group")
            .setView(container)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Save") { _, _ ->
                val name = input.text.toString().trim()
                if (name.isNotEmpty() && GuestTabStore.renameGroup(group.id, name)) {
                    refreshGroupsAndTabs()
                    onRenamed()
                }
            }
            .show()
    }

    private fun showTabGroupManagerSheet() {
        val dialog = Dialog(this)
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setGravity(Gravity.BOTTOM)
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        }

        var isEditing = false

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(16), dp(16), dp(20))
            background = GradientDrawable().apply {
                shape = GradientDrawable.RECTANGLE
                setColor(Color.WHITE)
                cornerRadii = floatArrayOf(
                    dp(24).toFloat(), dp(24).toFloat(),
                    dp(24).toFloat(), dp(24).toFloat(),
                    0f, 0f,
                    0f, 0f,
                )
            }
        }

        // Header: Edit pill | "Tab Groups" | Blue checkmark circle
        val header = FrameLayout(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(40),
            ).apply { bottomMargin = dp(14) }
        }

        val editButton = TextView(this).apply {
            text = "Edit"
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
            setTextColor(Color.parseColor("#1C1C1E"))
            gravity = Gravity.CENTER
            setPadding(dp(16), dp(6), dp(16), dp(6))
            background = GradientDrawable().apply {
                shape = GradientDrawable.RECTANGLE
                cornerRadius = dp(18).toFloat()
                setColor(Color.WHITE)
                setStroke(dp(1), Color.parseColor("#E5E5EA"))
            }
        }
        header.addView(
            editButton,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                dp(36),
                Gravity.START or Gravity.CENTER_VERTICAL,
            ),
        )

        val titleView = TextView(this).apply {
            text = "Tab Groups"
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
            setTypeface(null, Typeface.BOLD)
            setTextColor(Color.parseColor("#1C1C1E"))
            gravity = Gravity.CENTER
        }
        header.addView(
            titleView,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.CENTER,
            ),
        )

        val doneCircle = TextView(this).apply {
            text = "\u2713"
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f)
            setTypeface(null, Typeface.BOLD)
            setTextColor(Color.WHITE)
            gravity = Gravity.CENTER
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.parseColor("#007AFF"))
            }
            setOnClickListener { dialog.dismiss() }
        }
        header.addView(
            doneCircle,
            FrameLayout.LayoutParams(
                dp(36),
                dp(36),
                Gravity.END or Gravity.CENTER_VERTICAL,
            ),
        )
        root.addView(header)

        // Scrollable grouped card list
        val listCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = GradientDrawable().apply {
                shape = GradientDrawable.RECTANGLE
                cornerRadius = dp(18).toFloat()
                setColor(Color.parseColor("#F2F2F7"))
            }
        }
        val scrollView = ScrollView(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
            addView(
                listCard,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ),
            )
        }
        root.addView(scrollView)

        lateinit var rebuildList: () -> Unit

        fun showGroupContextMenu(group: GuestTabStore.TabGroup, anchor: View) {
            if (group.id == GuestTabStore.DEFAULT_GROUP_ID) return
            val menu = createMenuContainer()
            var popup: PopupWindow? = null
            menu.addView(menuRow("Rename") {
                popup?.dismiss()
                showRenameGroupDialog(group) { rebuildList() }
            })
            menu.addView(menuDivider())
            menu.addView(menuRow("Delete", textColor = COLOR_DESTRUCTIVE) {
                popup?.dismiss()
                if (GuestTabStore.deleteGroup(group.id)) {
                    refreshGroupsAndTabs()
                    rebuildList()
                }
            })
            popup = showPopupMenu(menu, anchor, alignEnd = false)
        }

        rebuildList = {
            listCard.removeAllViews()
            val groups = GuestTabStore.groups()
            val activeId = GuestTabStore.activeGroupId
            groups.forEachIndexed { index, group ->
                val isDefault = group.id == GuestTabStore.DEFAULT_GROUP_ID
                val isSelected = group.id == activeId
                val row = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    setPadding(dp(16), dp(14), dp(16), dp(14))
                    isClickable = true
                    isFocusable = true
                }

                val iconView = TextView(this).apply {
                    text = if (isDefault) "\u25A2" else "\u2750"
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
                    setTextColor(Color.parseColor("#007AFF"))
                    gravity = Gravity.CENTER
                }
                row.addView(
                    iconView,
                    LinearLayout.LayoutParams(dp(24), ViewGroup.LayoutParams.WRAP_CONTENT).apply {
                        marginEnd = dp(12)
                    },
                )

                val nameView = TextView(this).apply {
                    text = groupTitle(group)
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
                    setTextColor(Color.parseColor("#1C1C1E"))
                    maxLines = 1
                    ellipsize = TextUtils.TruncateAt.END
                }
                row.addView(
                    nameView,
                    LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f),
                )

                if (isEditing && !isDefault) {
                    val renameBtn = TextView(this).apply {
                        text = "Rename"
                        setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
                        setTextColor(Color.parseColor("#007AFF"))
                        setPadding(dp(8), dp(4), dp(8), dp(4))
                        setOnClickListener { showRenameGroupDialog(group) { rebuildList() } }
                    }
                    val deleteBtn = TextView(this).apply {
                        text = "Delete"
                        setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
                        setTextColor(COLOR_DESTRUCTIVE)
                        setPadding(dp(8), dp(4), dp(4), dp(4))
                        setOnClickListener {
                            if (GuestTabStore.deleteGroup(group.id)) {
                                refreshGroupsAndTabs()
                                rebuildList()
                            }
                        }
                    }
                    row.addView(renameBtn)
                    row.addView(deleteBtn)
                } else if (isSelected) {
                    val checkView = TextView(this).apply {
                        text = "\u2713"
                        setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
                        setTypeface(null, Typeface.BOLD)
                        setTextColor(Color.parseColor("#007AFF"))
                    }
                    row.addView(checkView)
                }

                row.setOnClickListener {
                    if (!isEditing) {
                        GuestTabStore.setActiveGroup(group.id)
                        refreshGroupsAndTabs()
                        dialog.dismiss()
                    }
                }
                if (!isDefault) {
                    row.setOnLongClickListener {
                        showGroupContextMenu(group, row)
                        true
                    }
                }

                listCard.addView(
                    row,
                    LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                    ),
                )
                if (index < groups.lastIndex) {
                    val divider = View(this).apply {
                        setBackgroundColor(Color.parseColor("#E2E2E7"))
                    }
                    listCard.addView(
                        divider,
                        LinearLayout.LayoutParams(
                            ViewGroup.LayoutParams.MATCH_PARENT,
                            dp(1),
                        ).apply {
                            marginStart = dp(52)
                        },
                    )
                }
            }
        }

        editButton.setOnClickListener {
            isEditing = !isEditing
            editButton.text = if (isEditing) "Done" else "Edit"
            rebuildList()
        }

        rebuildList()

        // Bottom pill: "+ New Empty Tab Group"
        val addRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(18), dp(14), dp(18), dp(14))
            background = GradientDrawable().apply {
                shape = GradientDrawable.RECTANGLE
                cornerRadius = dp(24).toFloat()
                setColor(Color.parseColor("#F2F2F7"))
            }
            setOnClickListener {
                showNewGroupDialog { group ->
                    GuestTabStore.setActiveGroup(group.id)
                    refreshGroupsAndTabs()
                    rebuildList()
                }
            }
        }
        val plusIcon = TextView(this).apply {
            text = "+"
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f)
            setTextColor(Color.parseColor("#007AFF"))
            gravity = Gravity.CENTER
        }
        addRow.addView(
            plusIcon,
            LinearLayout.LayoutParams(dp(24), ViewGroup.LayoutParams.WRAP_CONTENT).apply {
                marginEnd = dp(12)
            },
        )
        val addLabel = TextView(this).apply {
            text = "New Empty Tab Group"
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
            setTextColor(Color.parseColor("#1C1C1E"))
        }
        addRow.addView(addLabel)
        root.addView(
            addRow,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply {
                topMargin = dp(14)
            },
        )

        dialog.setContentView(root)
        dialog.show()
    }

    /** Settings jumps straight to this app's page in the system Settings app
     *  instead of showing an in-app version dialog. The overview stays on the
     *  back stack, so Back from Settings returns here and one more Back
     *  reveals the browser. */
    private fun openSystemAppSettings() {
        val intent = Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.fromParts("package", packageName, null),
        )
        if (runCatching { startActivity(intent) }.isFailure) {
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

    /** The bottom "+" button starts a fresh tab: a null active tab tells
     *  HomeActivity to show a blank content area. */
    private fun onNewTab() {
        GuestTabStore.setActive(null)
        finish()
    }

    /** Items are the open tabs in the active group. */
    private class TabOverviewAdapter(
        private val onSelectTab: (String) -> Unit,
        private val onCloseTab: (String) -> Unit,
        private val onLongPressTab: (GuestTabStore.GuestTab, View) -> Unit,
    ) : RecyclerView.Adapter<RecyclerView.ViewHolder>() {

        private val tabs = mutableListOf<GuestTabStore.GuestTab>()

        fun submit(newTabs: List<GuestTabStore.GuestTab>) {
            tabs.clear()
            tabs.addAll(newTabs)
            notifyDataSetChanged()
        }

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): RecyclerView.ViewHolder {
            val inflater = LayoutInflater.from(parent.context)
            return TabViewHolder(ItemTabOverviewBinding.inflate(inflater, parent, false))
        }

        override fun onBindViewHolder(holder: RecyclerView.ViewHolder, position: Int) {
            if (holder is TabViewHolder) holder.bind(tabs[position])
        }

        override fun getItemCount(): Int = tabs.size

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
                itemBinding.bindSnapshot(tab.tabId)
            }
        }
    }

    private companion object {
        const val TAG = "TabOverviewActivity"
        const val SPAN_COUNT = 2
        const val COLOR_SELECTED = 0xFF1C1C1E.toInt()
        const val COLOR_UNSELECTED = 0xFF8E8E93.toInt()
        const val COLOR_DIVIDER = 0xFFE5E5EA.toInt()
        const val COLOR_DESTRUCTIVE = 0xFFFF3B30.toInt()
    }
}

/** Shows the card's own live thumbnail. Two tabs may share an address (the
 *  same Realm opened in a new tab), so the snapshot is keyed by tab id. */
private fun ItemTabOverviewBinding.bindSnapshot(tabId: String) {
    val snapshot = GuestTabStore.snapshot(tabId)
    if (snapshot != null) {
        ivSnapshot.setImageBitmap(snapshot)
        ivSnapshot.visibility = View.VISIBLE
    } else {
        ivSnapshot.setImageDrawable(null)
        ivSnapshot.visibility = View.GONE
    }
}
