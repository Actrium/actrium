package io.actrium.app.home

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.UUID
import java.util.concurrent.Executors

/**
 * User favorites from the address-bar star, mirroring the macOS bookmark
 * toggle (BrowserDataRepository: one row per address, upsert by address).
 * An entry is a title plus its address; tapping the star adds it, tapping
 * again removes it. Persisted write-through to a JSON file.
 *
 * Main-thread only; only the file write is offloaded.
 */
object FavoriteStore {

    class Favorite(val id: String, var title: String, val address: String)

    private val favorites = mutableListOf<Favorite>()

    private var storeFile: File? = null
    private val persistExecutor = Executors.newSingleThreadExecutor()

    /** Loads the persisted favorites once per process. */
    fun init(context: Context) {
        if (storeFile != null) return
        val file = File(context.filesDir, FAVORITES_FILE_NAME)
        storeFile = file
        if (!file.exists()) return
        runCatching {
            val json = JSONObject(file.readText())
            val array = json.optJSONArray("favorites") ?: JSONArray()
            favorites.clear()
            for (index in 0 until array.length()) {
                val item = array.getJSONObject(index)
                favorites += Favorite(
                    id = item.optString("id").ifEmpty { UUID.randomUUID().toString() },
                    title = item.optString("title"),
                    address = item.getString("address"),
                )
            }
        }
    }

    fun all(): List<Favorite> = favorites.toList()

    fun contains(address: String): Boolean = favorites.any { it.address == address }

    /** Adds the favorite or refreshes the title when the address is already
     *  favorited (macOS upsert semantics). */
    fun add(title: String, address: String) {
        val existing = favorites.indexOfFirst { it.address == address }
        if (existing >= 0) {
            favorites[existing].title = title
        } else {
            favorites.add(Favorite(UUID.randomUUID().toString(), title, address))
        }
        persist()
    }

    fun remove(address: String) {
        favorites.removeAll { it.address == address }
        persist()
    }

    private fun persist() {
        val file = storeFile ?: return
        val snapshot = JSONObject().put(
            "favorites",
            JSONArray().apply {
                favorites.forEach { favorite ->
                    put(
                        JSONObject()
                            .put("id", favorite.id)
                            .put("title", favorite.title)
                            .put("address", favorite.address),
                    )
                }
            },
        )
        persistExecutor.execute {
            runCatching { file.writeText(snapshot.toString()) }
        }
    }

    private const val FAVORITES_FILE_NAME = "tab_favorites.json"
}
