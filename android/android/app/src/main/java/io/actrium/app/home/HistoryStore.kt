package io.actrium.app.home

import android.content.Context
import android.net.Uri
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors

/**
 * Visited pages, keyed by address (one row per address, the newest visit
 * wins). Mirrors the shell history the iOS start page lists by day: entries
 * are recorded from the web view's settled addresses and from attached
 * actr:// Realm fronts, and shown in the start page's History section, folded
 * by calendar day. Persisted write-through to a JSON file so history survives
 * restarts.
 *
 * Main-thread only; only the file write is offloaded.
 */
object HistoryStore {

    class Entry(val address: String, var title: String, var visitedAt: Long)

    private val entries = mutableListOf<Entry>()

    private var storeFile: File? = null
    private val persistExecutor = Executors.newSingleThreadExecutor()

    /** Loads the persisted history once per process. */
    fun init(context: Context) {
        if (storeFile != null) return
        val file = File(context.filesDir, HISTORY_FILE_NAME)
        storeFile = file
        if (!file.exists()) return
        runCatching {
            val json = JSONObject(file.readText())
            val array = json.optJSONArray("history") ?: JSONArray()
            entries.clear()
            for (index in 0 until array.length()) {
                val item = array.getJSONObject(index)
                val address = item.optString("address")
                if (address.isEmpty()) continue
                entries += Entry(
                    address = address,
                    title = item.optString("title"),
                    visitedAt = item.optLong("visitedAt"),
                )
            }
        }
    }

    /** Every visit, newest first. */
    fun all(): List<Entry> = entries.sortedByDescending { it.visitedAt }

    /** Records a settled page. Web pages and actr:// Realm addresses are
     *  kept; about: and every other internal scheme is not. */
    fun record(title: String, address: String) {
        if (!isRecordableAddress(address)) return
        val now = System.currentTimeMillis()
        val existing = entries.firstOrNull { it.address == address }
        if (existing != null) {
            if (title.isNotEmpty()) existing.title = title
            existing.visitedAt = now
        } else {
            entries.add(
                Entry(
                    address = address,
                    title = title.ifEmpty { address },
                    visitedAt = now,
                ),
            )
        }
        // Bounded so the JSON file and the start page stay small.
        if (entries.size > MAX_ENTRIES) {
            entries.sortByDescending { it.visitedAt }
            entries.subList(MAX_ENTRIES, entries.size).clear()
        }
        persist()
    }

    /** Refreshes the title of an already-recorded address. */
    fun updateTitle(title: String, address: String) {
        if (title.isEmpty()) return
        val existing = entries.firstOrNull { it.address == address } ?: return
        if (existing.title == title) return
        existing.title = title
        persist()
    }

    fun remove(address: String) {
        if (entries.removeAll { it.address == address }) persist()
    }

    /** http(s) pages and actr:// Realm pages are the only addresses the
     *  history lists; about: and data: pages never enter it. */
    private fun isRecordableAddress(address: String): Boolean {
        return when (Uri.parse(address.trim()).scheme?.lowercase()) {
            "http", "https", "actr" -> true
            else -> false
        }
    }

    private fun persist() {
        val file = storeFile ?: return
        val snapshot = JSONObject().put(
            "history",
            JSONArray().apply {
                entries.forEach { entry ->
                    put(
                        JSONObject()
                            .put("address", entry.address)
                            .put("title", entry.title)
                            .put("visitedAt", entry.visitedAt),
                    )
                }
            },
        )
        persistExecutor.execute {
            runCatching { file.writeText(snapshot.toString()) }
        }
    }

    private const val HISTORY_FILE_NAME = "browser_history.json"
    private const val MAX_ENTRIES = 500
}
