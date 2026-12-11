package io.actrium.app.home

import android.content.Context
import android.net.Uri
import android.os.Handler
import android.os.Looper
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
 * parity): one row per http(s) address in the shared SQLite browser_bookmarks
 * table, persisted through BrowserDataRepository so local mutations schedule a
 * browser-storage sync round.
 *
 * The in-memory list mirrors the database for synchronous star rendering and
 * the tab overview grid. On first init, any legacy tab_favorites.json entries
 * are imported into SQLite once, then the JSON file is renamed to .migrated.
 *
 * Main-thread only for reads and listeners; database work runs on [ioScope].
 */
object FavoriteStore {

    class Favorite(val id: String, var title: String, val address: String)

    private val ioScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mainHandler = Handler(Looper.getMainLooper())
    private val favorites = mutableListOf<Favorite>()
    private val listeners = mutableSetOf<() -> Unit>()
    private var repository: BrowserDataRepository? = null
    private var legacyFile: File? = null

    @Volatile
    private var initialized = false

    /** Starts the shared repository load (and legacy JSON migration) once per
     *  process. Later calls are no-ops. */
    @Synchronized
    fun init(context: Context) {
        if (initialized) return
        initialized = true
        val appContext = context.applicationContext
        val repo = BrowserSyncStack.getInstance(appContext).repository
        repository = repo
        legacyFile = File(appContext.filesDir, LEGACY_FAVORITES_FILE_NAME)
        ioScope.launch {
            migrateLegacyFavorites(repo)
            val loaded = repo.loadBookmarks().map { item ->
                Favorite(id = item.id, title = item.title, address = item.address)
            }
            mainHandler.post {
                // Keep any star toggled while the initial read was in flight.
                val merged = (favorites + loaded).distinctBy { it.address }
                favorites.clear()
                favorites.addAll(merged)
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

    /** Adds the bookmark or refreshes its title when the address is already
     *  bookmarked (macOS upsert semantics). Non-http(s) addresses are ignored. */
    fun add(title: String, address: String) {
        if (!isBookmarkable(address)) return
        val existing = favorites.indexOfFirst { it.address == address }
        if (existing >= 0) {
            favorites[existing].title = title
        } else {
            favorites.add(0, Favorite(UUID.randomUUID().toString(), title, address))
        }
        notifyListeners()
        val repo = repository ?: return
        ioScope.launch { repo.upsertBookmark(title, address) }
    }

    fun remove(address: String) {
        if (favorites.removeAll { it.address == address }) {
            notifyListeners()
        }
        val repo = repository ?: return
        ioScope.launch { repo.deleteBookmark(address) }
    }

    private suspend fun migrateLegacyFavorites(repo: BrowserDataRepository) {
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
        if (entries.all { (title, address) -> repo.upsertBookmark(title, address) }) {
            file.renameTo(File(file.parentFile, "$LEGACY_FAVORITES_FILE_NAME.migrated"))
        }
    }

    private fun isBookmarkable(address: String): Boolean =
        Uri.parse(address).scheme?.lowercase() in setOf("http", "https")

    private fun notifyListeners() {
        listeners.toList().forEach { it() }
    }

    private const val LEGACY_FAVORITES_FILE_NAME = "tab_favorites.json"
}
