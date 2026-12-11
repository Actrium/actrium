package io.actrium.app.home

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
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

    data class ScrollOffset(val x: Double, val y: Double)

    /** Everything needed to (re)attach a tab's guest. Plain class: the byte
     *  array makes a data class's structural equality meaningless.
     *  fingerprint/packageBytes/profileJson are null for a tab restored from
     *  disk whose address has not been re-resolved yet. */
    class GuestTab(
        val tabId: String,
        var title: String,
        val address: String,
        val fingerprint: String?,
        val packageBytes: ByteArray?,
        val profileJson: String?,
        val frontRevision: String? = null,
        val scrollOffsets: MutableMap<String, ScrollOffset> = mutableMapOf(),
    ) {
        /** The guest payload is available to show without re-resolving. */
        val isLoaded: Boolean get() = packageBytes != null && profileJson != null &&
            !frontRevision.isNullOrEmpty() && fingerprint != null
    }

    private val openTabs = mutableListOf<GuestTab>()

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

    var activeTabId: String? = null
        private set

    /** Changes only for explicit tab operations in the overview. Home uses a
     *  snapshot to distinguish an actual selection from dismissing the UI. */
    var selectionVersion: Long = 0L
        private set

    private var sessionFile: File? = null
    private val persistExecutor = Executors.newSingleThreadExecutor()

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
            val restored = mutableListOf<GuestTab>()
            val array = json.optJSONArray("tabs") ?: JSONArray()
            for (index in 0 until array.length()) {
                val tab = array.getJSONObject(index)
                restored += GuestTab(
                    tabId = tab.getString("tabId"),
                    title = tab.optString("title"),
                    address = tab.getString("address"),
                    fingerprint = null,
                    packageBytes = null,
                    profileJson = null,
                    scrollOffsets = parseScrollOffsets(tab.optJSONObject("scrollOffsets")),
                )
            }
            openTabs.clear()
            openTabs.addAll(restored)
            activeTabId = if (!json.has("activeTabId")) {
                restored.firstOrNull()?.tabId
            } else {
                val persistedId = json.optString("activeTabId")
                when {
                    // An empty ID is an explicitly selected blank tab, not
                    // missing session data.
                    persistedId.isEmpty() -> null
                    restored.any { it.tabId == persistedId } -> persistedId
                    else -> restored.firstOrNull()?.tabId
                }
            }
            // Restored tabs keep the thumbnail captured when they were last
            // visible (stale, but far better than a black placeholder).
            for (tab in restored) {
                val png = File(dir, "${tab.tabId}.png")
                if (png.exists()) {
                    BitmapFactory.decodeFile(png.absolutePath)?.let { snapshots[tab.tabId] = it }
                }
            }
        }
    }

    fun tabs(): List<GuestTab> = openTabs.toList()

    fun activeTab(): GuestTab? = openTabs.firstOrNull { it.tabId == activeTabId }

    fun snapshot(tabId: String): Bitmap? = snapshots[tabId]

    /** Stores the thumbnail only for a known tab; an untracked surface never
     *  enters the overview. Also written to disk so the thumbnail survives a
     *  restart. */
    fun setSnapshot(tabId: String, bitmap: Bitmap) {
        if (openTabs.none { it.tabId == tabId }) return
        snapshots[tabId] = bitmap
        val dir = snapshotDir ?: return
        persistExecutor.execute {
            runCatching {
                dir.mkdirs()
                File(dir, "$tabId.png").outputStream().use {
                    bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)
                }
            }
        }
    }

    /** Adds the tab or replaces the payload of an existing one (same tabId),
     *  keeping its position, and makes it active. */
    fun upsert(tab: GuestTab) {
        val index = openTabs.indexOfFirst { it.tabId == tab.tabId }
        if (index >= 0) {
            openTabs[index] = tab
        } else {
            openTabs.add(tab)
        }
        activeTabId = tab.tabId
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

    fun updateTitle(tabId: String, title: String) {
        openTabs.firstOrNull { it.tabId == tabId }?.let {
            it.title = title
            persist()
        }
    }

    fun scrollOffsetsJson(tabId: String): JSONObject {
        val offsets = openTabs.firstOrNull { it.tabId == tabId }?.scrollOffsets.orEmpty()
        return scrollOffsetsToJson(offsets)
    }

    fun updateScrollOffsets(tabId: String, offsets: Map<String, ScrollOffset>) {
        if (offsets.isEmpty()) return
        val tab = openTabs.firstOrNull { it.tabId == tabId } ?: return
        var changed = false
        offsets.forEach { (containerId, offset) ->
            if (tab.scrollOffsets[containerId] != offset) {
                tab.scrollOffsets[containerId] = offset
                changed = true
            }
        }
        if (changed) persist()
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

    /** Write-through snapshot of id/title/address + active tab (macOS
     *  saveSession parity: content bytes are never persisted). */
    private fun persist() {
        val file = sessionFile ?: return
        val snapshot = JSONObject()
            .put("activeTabId", activeTabId ?: "")
            .put(
                "tabs",
                JSONArray().apply {
                    openTabs.forEach { tab ->
                        put(
                            JSONObject()
                                .put("tabId", tab.tabId)
                                .put("title", tab.title)
                                .put("address", tab.address)
                                .put("scrollOffsets", scrollOffsetsToJson(tab.scrollOffsets)),
                        )
                    }
                },
            )
        persistExecutor.execute {
            runCatching { file.writeText(snapshot.toString()) }
        }
    }

    private fun scrollOffsetsToJson(offsets: Map<String, ScrollOffset>): JSONObject =
        JSONObject().apply {
            offsets.forEach { (containerId, offset) ->
                put(containerId, JSONObject().put("x", offset.x).put("y", offset.y))
            }
        }

    private fun parseScrollOffsets(json: JSONObject?): MutableMap<String, ScrollOffset> {
        if (json == null) return mutableMapOf()
        val result = mutableMapOf<String, ScrollOffset>()
        json.keys().forEach { key ->
            val value = json.optJSONObject(key) ?: return@forEach
            val x = value.optDouble("x", Double.NaN)
            val y = value.optDouble("y", Double.NaN)
            if (key.isNotBlank() && key.length <= 128 && x.isFinite() && y.isFinite()) {
                result[key] = ScrollOffset(x, y)
            }
        }
        return result
    }

    private const val SESSION_FILE_NAME = "tab_session.json"
    private const val SNAPSHOT_DIR_NAME = "tab_snapshots"
}
