package io.actrium.app.home

import android.content.Context
import android.net.Uri
import android.os.Handler
import android.os.Looper
import io.actrium.app.data.repository.AppBookmarkRepository
import io.actrium.app.data.repository.BrowserDataRepository
import io.actrium.app.data.sync.BrowserSyncStack
import java.io.File
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject

/**
 * Address-bar bookmark store (macOS BookmarkViewModel + BrowserDataRepository
 * parity). The list merges the two stores the product keeps apart:
 *
 *  - `http(s)` pages: one row per address in the shared SQLite
 *    browser_bookmarks table, persisted through BrowserDataRepository so local
 *    mutations schedule a browser-storage sync round;
 *  - Realm pages (`actr://…`) and other non-web targets: rows in the app-local
 *    bookmarks table through AppBookmarkRepository, because the shared browser
 *    page schema must not store ACTR/system addresses.
 *
 * The in-memory list mirrors both databases for synchronous star rendering and
 * the start page grid. On first init, any legacy tab_favorites.json entries
 * are imported into the store that accepts their scheme once, then the JSON
 * file is renamed to .migrated.
 *
 * Main-thread only for reads and listeners; database work runs on [ioScope].
 */
object FavoriteStore {

    class Favorite(
        val id: String,
        var title: String,
        val address: String,
        val createdAtUnixSeconds: Long,
    )

    private val ioScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mainHandler = Handler(Looper.getMainLooper())
    private val favorites = mutableListOf<Favorite>()
    private val listeners = mutableSetOf<() -> Unit>()
    private var repository: BrowserDataRepository? = null
    private var appBookmarks: AppBookmarkRepository? = null
    private var legacyFile: File? = null

    @Volatile
    private var initialized = false

    // Addresses un-starred while the initial database read is in flight;
    // consulted on the main thread when merging the startup snapshot.
    private var initialLoadComplete = false
    private val removedDuringInitialLoad = mutableSetOf<String>()

    /** Starts the shared repository load (and legacy JSON migration) once per
     *  process. Later calls are no-ops. */
    @Synchronized
    fun init(context: Context) {
        if (initialized) return
        initialized = true
        val appContext = context.applicationContext
        val repo = BrowserSyncStack.getInstance(appContext).repository
        repository = repo
        appBookmarks = AppBookmarkRepository(appContext)
        legacyFile = File(appContext.filesDir, LEGACY_FAVORITES_FILE_NAME)
        ioScope.launch {
            migrateLegacyFavorites()
            val webRows = repo.loadBookmarks().map { item ->
                Favorite(
                    id = item.id,
                    title = item.title,
                    address = item.address,
                    createdAtUnixSeconds = item.createdAtUnixSeconds,
                )
            }
            val appRows = appBookmarks?.loadAll().orEmpty().map { item ->
                Favorite(
                    id = item.id,
                    title = item.title,
                    address = item.address,
                    createdAtUnixSeconds = item.createdAtUnixSeconds,
                )
            }
            val loaded = (webRows + appRows).sortedByDescending { it.createdAtUnixSeconds }
            mainHandler.post {
                // Keep stars toggled while the initial read was in flight,
                // and never resurrect addresses removed during that window.
                val merged = (
                    favorites + loaded.filterNot { removedDuringInitialLoad.contains(it.address) }
                    ).distinctBy { it.address }
                favorites.clear()
                favorites.addAll(merged)
                initialLoadComplete = true
                removedDuringInitialLoad.clear()
                notifyListeners()
            }
        }
    }

    fun addListener(listener: () -> Unit) {
        mainHandler.post { listeners.add(listener) }
    }

    fun removeListener(listener: () -> Unit) {
        mainHandler.post { listeners.remove(listener) }
    }

    fun all(): List<Favorite> = favorites.toList()

    fun contains(address: String): Boolean = favorites.any { it.address == address }

    /** Whether the address can be favorited: web pages and Realm pages yes,
     *  `about:` system pages and other internal schemes no. */
    fun canBookmark(address: String): Boolean = isBookmarkable(address)

    /** Adds the bookmark. Web rows refresh their title in the shared store
     *  (upsert semantics); app-local rows are first-write-wins, so an address
     *  that is already bookmarked keeps the stored title and is not written
     *  again. System pages (`about:`) and other non-addressable targets are
     *  ignored; Realm pages (`actr://…`) are bookmarks like web pages. */
    fun add(title: String, address: String) {
        if (!isBookmarkable(address)) return
        val existing = favorites.indexOfFirst { it.address == address }
        if (existing >= 0) {
            if (!isBrowserAddress(address)) return
            favorites[existing].title = title
            notifyListeners()
            ioScope.launch { upsertPersisted(title, address) }
            return
        }
        favorites.add(
            0,
            Favorite(
                id = UUID.randomUUID().toString(),
                title = title,
                address = address,
                createdAtUnixSeconds = currentUnixSeconds(),
            ),
        )
        notifyListeners()
        ioScope.launch { upsertPersisted(title, address) }
    }

    fun remove(address: String) {
        if (!initialLoadComplete) removedDuringInitialLoad.add(address)
        if (favorites.removeAll { it.address == address }) {
            notifyListeners()
        }
        ioScope.launch { deletePersisted(address) }
    }

    /** Deletes the row from the store that owns the address and mirrors the
     *  deletion into the in-memory list. Used by the Library page, which has
     *  to report whether the removal succeeded. */
    suspend fun removePersisted(address: String): Boolean {
        val removed = deletePersisted(address)
        if (removed) {
            mainHandler.post {
                if (favorites.removeAll { it.address == address }) notifyListeners()
            }
        }
        return removed
    }

    private suspend fun upsertPersisted(title: String, address: String): Boolean =
        if (isBrowserAddress(address)) {
            repository?.upsertBookmark(title, address) ?: false
        } else {
            appBookmarks?.add(title, address) ?: false
        }

    private suspend fun deletePersisted(address: String): Boolean =
        if (isBrowserAddress(address)) {
            repository?.deleteBookmark(address) ?: false
        } else {
            appBookmarks?.delete(address) ?: false
        }

    private suspend fun migrateLegacyFavorites() {
        val file = legacyFile ?: return
        if (!file.exists()) return
        val entries = runCatching {
            val array = JSONObject(file.readText()).optJSONArray("favorites") ?: JSONArray()
            (0 until array.length()).map { index ->
                val item = array.getJSONObject(index)
                item.optString("title") to item.getString("address")
            }
        }.getOrElse {
            file.renameTo(File(file.parentFile, "$LEGACY_FAVORITES_FILE_NAME.corrupt"))
            return
        }
        // Evaluate every entry: unsupported rows (e.g. legacy about: stars) are
        // skipped, and one failed row must not skip the rest. Rename only when
        // all bookmarkable rows succeeded so failures retry next launch.
        val succeeded = entries.map { (title, address) ->
            !isBookmarkable(address) || upsertPersisted(title, address)
        }.all { it }
        if (succeeded) {
            file.renameTo(File(file.parentFile, "$LEGACY_FAVORITES_FILE_NAME.migrated"))
        }
    }

    private fun isBrowserAddress(address: String): Boolean =
        Uri.parse(address).scheme?.lowercase() in setOf("http", "https")

    /** Web and Realm pages are bookmarkable; `about:` system pages and other
     *  internal schemes are not. Mirrors the macOS/iOS Favorites rule. */
    private fun isBookmarkable(address: String): Boolean {
        val uri = Uri.parse(address.trim())
        val scheme = uri.scheme?.lowercase()
        val bookmarkableScheme = scheme in setOf("http", "https", "actr")
        return bookmarkableScheme && !uri.host.isNullOrEmpty()
    }

    private fun notifyListeners() {
        listeners.toList().forEach { it() }
    }

    private fun currentUnixSeconds(): Long = System.currentTimeMillis() / 1000

    private const val LEGACY_FAVORITES_FILE_NAME = "tab_favorites.json"
}
