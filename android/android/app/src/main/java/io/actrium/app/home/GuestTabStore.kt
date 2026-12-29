package io.actrium.app.home

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Handler
import android.os.Looper
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.UUID
import java.util.concurrent.Executors

/**
 * Process-wide list of open guest tabs. Every guest the home page loads is a
 * tab (Safari model): navigation upserts a tab, the overview lists them, and
 * exactly one tab is active at a time. `activeTabId == null` means the user
 * asked for a fresh tab and the home page should show a blank content area.
 *
 * Like macOS (BrowserDataRepository.saveSession), the session is persisted
 * write-through as tab id/title/address plus the active tab — never package
 * bytes. On launch the addresses are re-resolved through the normal verified
 * navigation path, which restores the content.
 *
 * Main-thread only: both HomeActivity and TabOverviewActivity touch it from
 * the UI thread. Only the file write is offloaded.
 */
object GuestTabStore {

    data class TabGroup(
        val id: String,
        var name: String,
    )

    enum class StartPageSection {
        FAVORITES,
        HISTORY,
    }

    /** Everything needed to (re)attach a tab's guest. Plain class: the byte
     *  array makes a data class's structural equality meaningless.
     *  fingerprint/packageBytes/profileJson are null for a tab restored from
     *  disk whose address has not been re-resolved yet. */
    class GuestTab(
        val tabId: String,
        var title: String,
        val address: String,
        /** Canonical `realmId@domain` of the Realm this tab renders, if any. */
        val realmName: String? = null,
        val fingerprint: String?,
        val packageBytes: ByteArray?,
        val profileJson: String?,
        val frontRevision: String? = null,
        val scrollOffsets: ScrollOffsetBook = ScrollOffsetBook(),
        var groupId: String = DEFAULT_GROUP_ID,
    ) {
        /** The guest payload is available to show without re-resolving. */
        val isLoaded: Boolean get() = packageBytes != null && profileJson != null &&
            !frontRevision.isNullOrEmpty() && fingerprint != null
    }

    private val openTabs = mutableListOf<GuestTab>()
    private val tabGroups = mutableListOf(TabGroup(DEFAULT_GROUP_ID, DEFAULT_GROUP_NAME))

    var activeGroupId: String = DEFAULT_GROUP_ID
        private set

    /** Content thumbnails keyed by tabId, persisted to disk (one PNG per tab
     *  under filesDir/tab_snapshots) so a session restored after a restart
     *  keeps its visuals. */
    private val snapshots = mutableMapOf<String, Bitmap>()
    private var snapshotDir: File? = null

    /** Tabs closed from the overview whose renderer sessions still need to be
     *  torn down by HomeActivity (the renderer pool lives there). */
    val pendingRendererClose = mutableSetOf<String>()

    /** An address the overview asked HomeActivity to open as a tab (favorites
     *  grid). Consumed by [takeOpenRequest]. */
    private var openRequest: String? = null
    private var openInNewTabRequest: String? = null
    private var startPageRequest: StartPageSection? = null

    var activeTabId: String? = null
        private set

    /** Changes only for explicit tab operations in the overview. Home uses a
     *  snapshot to distinguish an actual selection from dismissing the UI. */
    var selectionVersion: Long = 0L
        private set

    private var sessionFile: File? = null
    private val persistExecutor = Executors.newSingleThreadExecutor()
    private val mainHandler = Handler(Looper.getMainLooper())
    private var pendingScrollPersist: Runnable? = null

    /** Loads the persisted session once per process. Later calls are no-ops
     *  so activity recreation does not clobber live tabs. */
    fun init(context: Context) {
        if (sessionFile != null) return
        val file = File(context.filesDir, SESSION_FILE_NAME)
        sessionFile = file
        val dir = File(context.filesDir, SNAPSHOT_DIR_NAME)
        snapshotDir = dir
        if (!file.exists()) return
        runCatching {
            val json = JSONObject(file.readText())
            val restoredGroups = mutableListOf<TabGroup>()
            val groupsArray = json.optJSONArray("groups")
            if (groupsArray != null) {
                for (index in 0 until groupsArray.length()) {
                    val g = groupsArray.getJSONObject(index)
                    val id = g.optString("id")
                    val name = g.optString("name")
                    if (id.isNotEmpty() && name.isNotEmpty()) {
                        val restoredName = if (id == DEFAULT_GROUP_ID) DEFAULT_GROUP_NAME else name
                        restoredGroups += TabGroup(id, restoredName)
                    }
                }
            }
            val defaultIndex = restoredGroups.indexOfFirst { it.id == DEFAULT_GROUP_ID }
            if (defaultIndex < 0) {
                restoredGroups.add(0, TabGroup(DEFAULT_GROUP_ID, DEFAULT_GROUP_NAME))
            } else if (defaultIndex > 0) {
                val defaultGroup = restoredGroups.removeAt(defaultIndex)
                restoredGroups.add(0, defaultGroup)
            }
            tabGroups.clear()
            tabGroups.addAll(restoredGroups)
            val persistedGroupId = json.optString("activeGroupId")
            activeGroupId = if (restoredGroups.any { it.id == persistedGroupId }) {
                persistedGroupId
            } else {
                DEFAULT_GROUP_ID
            }

            val restored = mutableListOf<GuestTab>()
            // Tabs used the canonical Realm identity as their id before every
            // tab carried its own UUID; a fresh process has no renderer state
            // bound to the old id, so the rename is safe here.
            val renamedIds = mutableMapOf<String, String>()
            val legacySnapshotIds = mutableMapOf<String, String>()
            val array = json.optJSONArray("tabs") ?: JSONArray()
            for (index in 0 until array.length()) {
                val tab = array.getJSONObject(index)
                val rawGroupId = tab.optString("groupId").ifEmpty { DEFAULT_GROUP_ID }
                val validGroupId = if (restoredGroups.any { it.id == rawGroupId }) rawGroupId else DEFAULT_GROUP_ID
                val rawTabId = tab.getString("tabId")
                val tabId = if (isLegacyRealmTabId(rawTabId)) {
                    UUID.randomUUID().toString().also { renamedIds[rawTabId] = it }
                } else {
                    rawTabId
                }
                if (tabId != rawTabId) legacySnapshotIds[tabId] = rawTabId
                restored += GuestTab(
                    tabId = tabId,
                    title = tab.optString("title"),
                    address = tab.getString("address"),
                    realmName = tab.optString("realmName").takeIf { it.isNotEmpty() },
                    fingerprint = null,
                    packageBytes = null,
                    profileJson = null,
                    scrollOffsets = ScrollOffsetBook.fromJson(tab.optJSONObject("scrollOffsets")),
                    groupId = validGroupId,
                )
            }
            openTabs.clear()
            openTabs.addAll(restored)
            activeTabId = if (!json.has("activeTabId")) {
                restored.firstOrNull()?.tabId
            } else {
                val persistedId = json.optString("activeTabId")
                val renamedId = renamedIds[persistedId]
                when {
                    // An empty ID is an explicitly selected blank tab, not
                    // missing session data.
                    persistedId.isEmpty() -> null
                    restored.any { it.tabId == persistedId } -> persistedId
                    renamedId != null && restored.any { it.tabId == renamedId } -> renamedId
                    else -> restored.firstOrNull()?.tabId
                }
            }
            // Restored tabs keep the thumbnail captured when they were last
            // visible (stale, but far better than a black placeholder).
            val cardOptions = BitmapFactory.Options().apply {
                inPreferredConfig = Bitmap.Config.RGB_565
            }
            for (tab in restored) {
                val snapshotId = legacySnapshotIds[tab.tabId] ?: tab.tabId
                val png = File(dir, "$snapshotId.png")
                if (png.exists()) {
                    BitmapFactory.decodeFile(png.absolutePath, cardOptions)
                        ?.let { snapshots[tab.tabId] = it }
                }
            }
            if (renamedIds.isNotEmpty()) persist()
        }
    }

    fun tabs(): List<GuestTab> = openTabs.toList()

    fun groups(): List<TabGroup> {
        if (tabGroups.firstOrNull()?.id == DEFAULT_GROUP_ID) return tabGroups.toList()
        val defaultGroup = tabGroups.firstOrNull { it.id == DEFAULT_GROUP_ID } ?: return tabGroups.toList()
        return listOf(defaultGroup) + tabGroups.filter { it.id != DEFAULT_GROUP_ID }
    }

    fun tabsInGroup(groupId: String): List<GuestTab> = openTabs.filter { it.groupId == groupId }

    fun addGroup(name: String): TabGroup {
        val group = TabGroup(id = UUID.randomUUID().toString(), name = name)
        tabGroups.add(group)
        persist()
        return group
    }

    fun renameGroup(groupId: String, name: String): Boolean {
        if (groupId == DEFAULT_GROUP_ID) return false
        val trimmed = name.trim()
        if (trimmed.isEmpty()) return false
        val index = tabGroups.indexOfFirst { it.id == groupId }
        if (index < 0) return false
        tabGroups[index] = tabGroups[index].copy(name = trimmed)
        persist()
        return true
    }

    fun deleteGroup(groupId: String): Boolean {
        if (groupId == DEFAULT_GROUP_ID) return false
        val removed = tabGroups.removeAll { it.id == groupId }
        if (!removed) return false
        for (tab in openTabs) {
            if (tab.groupId == groupId) {
                tab.groupId = DEFAULT_GROUP_ID
            }
        }
        if (activeGroupId == groupId) {
            activeGroupId = DEFAULT_GROUP_ID
        }
        persist()
        return true
    }

    fun setActiveGroup(groupId: String) {
        if (tabGroups.any { it.id == groupId }) {
            activeGroupId = groupId
            persist()
        }
    }

    fun moveTabToGroup(tabId: String, targetGroupId: String) {
        if (tabGroups.none { it.id == targetGroupId }) return
        val tab = openTabs.firstOrNull { it.tabId == tabId } ?: return
        tab.groupId = targetGroupId
        persist()
    }

    fun duplicateTab(tabId: String): GuestTab? {
        val index = openTabs.indexOfFirst { it.tabId == tabId }
        if (index < 0) return null
        val source = openTabs[index]
        val copy = GuestTab(
            tabId = UUID.randomUUID().toString(),
            title = source.title,
            address = source.address,
            realmName = source.realmName,
            fingerprint = null,
            packageBytes = null,
            profileJson = null,
            groupId = source.groupId,
        )
        openTabs.add(index + 1, copy)
        snapshots[source.tabId]?.let { setSnapshot(copy.tabId, it) }
        persist()
        return copy
    }

    fun activeTab(): GuestTab? = openTabs.firstOrNull { it.tabId == activeTabId }

    fun snapshot(tabId: String): Bitmap? = snapshots[tabId]

    /** Stores the thumbnail only for a known tab; an untracked surface never
     *  enters the overview. Also written to disk so the thumbnail survives a
     *  restart. Cards are kept as RGB_565: a snapshot is opaque page content,
     *  so the smaller config halves what every open tab holds in memory and
     *  drops the unused alpha channel from the stored PNG. */
    fun setSnapshot(tabId: String, bitmap: Bitmap) {
        if (openTabs.none { it.tabId == tabId }) return
        val card = if (bitmap.config == Bitmap.Config.RGB_565) {
            bitmap
        } else {
            bitmap.copy(Bitmap.Config.RGB_565, false) ?: bitmap
        }
        snapshots[tabId] = card
        val dir = snapshotDir ?: return
        persistExecutor.execute {
            runCatching {
                dir.mkdirs()
                File(dir, "$tabId.png").outputStream().use {
                    card.compress(Bitmap.CompressFormat.PNG, 100, it)
                }
            }
        }
    }

    /** Adds the tab or replaces the payload of an existing one (same tabId),
     *  keeping its position. Only a foreground embed may change the active tab;
     *  a background adoption must preserve the user's newer selection. */
    fun upsert(tab: GuestTab, activate: Boolean = true) {
        val index = openTabs.indexOfFirst { it.tabId == tab.tabId }
        if (index >= 0) {
            tab.groupId = openTabs[index].groupId
            openTabs[index] = tab
        } else {
            if (tab.groupId == DEFAULT_GROUP_ID && tabGroups.any { it.id == activeGroupId }) {
                tab.groupId = activeGroupId
            }
            openTabs.add(tab)
        }
        if (activate) activeTabId = tab.tabId
        persist()
    }

    /** null requests a blank new tab from the home page. */
    fun setActive(tabId: String?) {
        activeTabId = tabId?.takeIf { id -> openTabs.any { it.tabId == id } }
        selectionVersion++
        persist()
    }

    /** Tells HomeActivity to open this address in a tab. */
    fun requestOpen(address: String) {
        openRequest = address
        selectionVersion++
    }

    fun takeOpenRequest(): String? = openRequest.also { openRequest = null }

    fun requestOpenInNewTab(address: String) {
        openInNewTabRequest = address
        selectionVersion++
    }

    fun takeOpenInNewTabRequest(): String? = openInNewTabRequest.also { openInNewTabRequest = null }

    fun requestStartPage(section: StartPageSection) {
        startPageRequest = section
        activeTabId = null
        selectionVersion++
        persist()
    }

    fun takeStartPageRequest(): StartPageSection? = startPageRequest.also { startPageRequest = null }

    fun updateTitle(tabId: String, title: String) {
        openTabs.firstOrNull { it.tabId == tabId }?.let {
            it.title = title
            persist()
        }
    }

    fun updateScrollOffsets(tabId: String, offsets: Map<String, ScrollOffset>) {
        if (offsets.isEmpty()) return
        val tab = openTabs.firstOrNull { it.tabId == tabId } ?: return
        var changed = false
        offsets.forEach { (containerId, offset) ->
            if (tab.scrollOffsets.put(containerId, offset)) changed = true
        }
        if (changed) scheduleScrollPersist()
    }

    /** Removes the tab and queues its renderer teardown. Closing the active
     *  tab activates its right neighbor, else the new last tab, else none. */
    fun close(tabId: String) {
        val index = openTabs.indexOfFirst { it.tabId == tabId }
        if (index < 0) return
        openTabs.removeAt(index)
        selectionVersion++
        pendingRendererClose += tabId
        snapshots.remove(tabId)
        snapshotDir?.let { dir ->
            persistExecutor.execute { runCatching { File(dir, "$tabId.png").delete() } }
        }
        if (activeTabId == tabId) {
            activeTabId = openTabs.getOrNull(index)?.tabId
                ?: openTabs.lastOrNull()?.tabId
        }
        persist()
    }

    private data class TabSnapshot(
        val tabId: String,
        val title: String,
        val address: String,
        val realmName: String?,
        val scrollOffsets: Map<String, ScrollOffset>,
        val groupId: String,
    )

    private data class GroupSnapshot(
        val id: String,
        val name: String,
    )

    private data class SessionSnapshot(
        val activeTabId: String?,
        val activeGroupId: String,
        val groups: List<GroupSnapshot>,
        val tabs: List<TabSnapshot>,
    ) {
        fun toJson(): JSONObject = JSONObject()
            .put("activeTabId", activeTabId ?: "")
            .put("activeGroupId", activeGroupId)
            .put("groups", JSONArray().apply {
                groups.forEach { group ->
                    put(JSONObject().put("id", group.id).put("name", group.name))
                }
            })
            .put("tabs", JSONArray().apply {
                tabs.forEach { tab ->
                    put(
                        JSONObject()
                            .put("tabId", tab.tabId)
                            .put("title", tab.title)
                            .put("address", tab.address)
                            .put("groupId", tab.groupId)
                            .apply { tab.realmName?.let { put("realmName", it) } }
                            .put(
                                "scrollOffsets",
                                JSONObject().apply {
                                    tab.scrollOffsets.forEach { (containerId, offset) ->
                                        put(containerId, JSONObject().put("x", offset.x).put("y", offset.y))
                                    }
                                },
                            ),
                    )
                }
            })
    }

    private fun scheduleScrollPersist() {
        pendingScrollPersist?.let { mainHandler.removeCallbacks(it) }
        val task = Runnable {
            pendingScrollPersist = null
            persist()
        }
        pendingScrollPersist = task
        mainHandler.postDelayed(task, SCROLL_PERSIST_DEBOUNCE_MS)
    }

    /** Write-through snapshot of id/title/address + active tab (macOS
     *  saveSession parity: content bytes are never persisted). Main thread
     *  captures an immutable snapshot; JSON encoding and disk I/O run on the
     *  persistence executor. */
    private fun persist() {
        val file = sessionFile ?: return
        pendingScrollPersist?.let {
            mainHandler.removeCallbacks(it)
            pendingScrollPersist = null
        }
        val snapshot = SessionSnapshot(
            activeTabId = activeTabId,
            activeGroupId = activeGroupId,
            groups = tabGroups.map { GroupSnapshot(it.id, it.name) },
            tabs = openTabs.map { tab ->
                TabSnapshot(tab.tabId, tab.title, tab.address, tab.realmName, tab.scrollOffsets.snapshot(), tab.groupId)
            },
        )
        persistExecutor.execute {
            runCatching { file.writeText(snapshot.toJson().toString()) }
        }
    }

    const val DEFAULT_GROUP_ID = "default"
    const val DEFAULT_GROUP_NAME = "No Tab Group"
    private const val SCROLL_PERSIST_DEBOUNCE_MS = 1_000L
    private const val SESSION_FILE_NAME = "tab_session.json"
    private const val SNAPSHOT_DIR_NAME = "tab_snapshots"
}
