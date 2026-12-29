package io.actrium.app.home

import android.content.Context
import android.net.Uri
import android.os.Handler
import android.os.Looper
import io.actrium.app.data.database.BrowserHistoryItem
import io.actrium.app.data.database.BrowserStorageDatabase
import io.actrium.app.data.repository.BrowserDataRepository
import io.actrium.app.data.sync.BrowserSyncStack
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * The shell's visit list, newest first. Realm fronts (`actr://`) live in the
 * Android-only `android_shell_history` table; web pages live only in the
 * synced `browser_history_pages` table, so a delete or a newer visit that
 * arrives from another device wins. Both tables share one database file.
 *
 * [all] merges them, and the start page's History section and
 * `about:history` both render that one list.
 *
 * Reads stay on the main thread from [entries]; SQLite and the shared table
 * are written on [executor] and republish the merged list through [onChanged].
 */
object HistoryStore {

    class Entry(val address: String, var title: String, var visitedAt: Long)

    /** Main-thread hook so a visible start page redraws after a change. */
    var onChanged: (() -> Unit)? = null

    private val entries = mutableListOf<Entry>()
    private val mainHandler = Handler(Looper.getMainLooper())
    private val executor = Executors.newSingleThreadExecutor()
    private val io = executor.asCoroutineDispatcher()
    private val scope = CoroutineScope(SupervisorJob() + io)

    private var database: BrowserStorageDatabase? = null
    private var repository: BrowserDataRepository? = null

    /** Loads the persisted history once per process. */
    fun init(context: Context) {
        if (database != null) return
        val stack = BrowserSyncStack.getInstance(context.applicationContext)
        database = stack.database
        repository = stack.repository
        scope.launch { publish(loadMerged()) }
    }

    /** Every visit across both tables, newest first. */
    fun all(): List<Entry> = synchronized(entries) { entries.toList() }

    /** Re-reads both tables; call before building a history page. */
    suspend fun refresh() {
        publish(loadMerged())
    }

    /** Records a settled page. Realm fronts enter the local table; web pages
     *  enter only the synced table, so sync stays their source of truth.
     *  [shared] is false for reloads, which record nothing. */
    fun record(title: String, address: String, shared: Boolean = true) {
        val normalized = address.trim()
        val target = historyTarget(normalized)
        if (target == HistoryTarget.NONE || (target == HistoryTarget.SHARED && !shared)) return
        val now = System.currentTimeMillis()
        val effectiveTitle = title.ifEmpty {
            synchronized(entries) { entries.firstOrNull { it.address == normalized }?.title }
                ?: normalized
        }
        synchronized(entries) {
            val existing = entries.firstOrNull { it.address == normalized }
            if (existing != null) {
                existing.title = effectiveTitle
                existing.visitedAt = now
            } else {
                entries.add(Entry(normalized, effectiveTitle, now))
            }
            entries.sortByDescending { it.visitedAt }
            if (entries.size > MAX_ENTRIES) {
                entries.subList(MAX_ENTRIES, entries.size).clear()
            }
        }
        scope.launch {
            when (target) {
                HistoryTarget.LOCAL -> database?.recordShellHistoryVisit(
                    BrowserHistoryItem(
                        title = effectiveTitle,
                        address = normalized,
                        visitedAtUnixSeconds = now / 1000,
                    ),
                )
                HistoryTarget.SHARED -> repository?.recordVisit(effectiveTitle, normalized)
                HistoryTarget.NONE -> Unit
            }
            publish(loadMerged())
        }
    }

    /** Refreshes the title of an already-recorded address. */
    fun updateTitle(title: String, address: String) {
        if (title.isEmpty()) return
        val normalized = address.trim()
        val existing = synchronized(entries) { entries.firstOrNull { it.address == normalized } }
            ?: return
        if (existing.title == title) return
        existing.title = title
        scope.launch {
            when (historyTarget(normalized)) {
                HistoryTarget.LOCAL -> database?.updateShellHistoryTitle(title, normalized)
                HistoryTarget.SHARED -> repository?.updateHistoryTitle(title, normalized)
                HistoryTarget.NONE -> Unit
            }
            publish(loadMerged())
        }
    }

    /** Drops the address from its table, e.g. a start page long-press. */
    fun remove(address: String) {
        scope.launch { removeNow(address) }
    }

    /** Awaitable form for the about:history delete action. */
    suspend fun removeNow(address: String): Boolean {
        val normalized = address.trim()
        val target = historyTarget(normalized)
        synchronized(entries) { entries.removeAll { it.address == normalized } }
        val removed = withContext(io) {
            when (target) {
                HistoryTarget.LOCAL -> database?.deleteShellHistory(normalized) ?: false
                HistoryTarget.SHARED -> repository?.deleteHistory(normalized) ?: false
                HistoryTarget.NONE -> false
            }
        }
        publish(loadMerged())
        return removed
    }

    private suspend fun loadMerged(): List<Entry> = withContext(io) {
        // The local table only owns Realm fronts; a web row left behind by an
        // earlier build must not mask a synced delete or a newer visit.
        val local = database?.loadShellHistory(MAX_ENTRIES).orEmpty()
            .filter { historyTarget(it.address) == HistoryTarget.LOCAL }
            .map { it.toVisit() }
        val shared = repository?.loadRecentHistory(MAX_ENTRIES).orEmpty().map { it.toVisit() }
        mergeHistory(local, shared, MAX_ENTRIES)
            .map { visit -> Entry(visit.address, visit.title, visit.visitedAtMillis) }
    }

    private fun publish(fresh: List<Entry>) {
        val apply: () -> Unit = {
            synchronized(entries) {
                entries.clear()
                entries.addAll(fresh)
            }
            onChanged?.invoke()
            Unit
        }
        if (Looper.myLooper() == Looper.getMainLooper()) apply() else mainHandler.post(apply)
    }

    private const val MAX_ENTRIES = BrowserStorageDatabase.MAX_HISTORY_ITEMS
}

/** Which table owns an address: Realm fronts stay local, web pages sync. */
internal enum class HistoryTarget { LOCAL, SHARED, NONE }

/** http(s) pages belong to the synced table alone; `actr://` Realm fronts
 *  stay device-local; about: and other internal schemes record nothing. */
internal fun historyTarget(address: String): HistoryTarget =
    historyTargetForScheme(Uri.parse(address.trim()).scheme)

internal fun historyTargetForScheme(scheme: String?): HistoryTarget {
    return when (scheme?.lowercase()) {
        "http", "https" -> HistoryTarget.SHARED
        "actr" -> HistoryTarget.LOCAL
        else -> HistoryTarget.NONE
    }
}

/** One persisted visit, free of Android types so [mergeHistory] stays testable. */
internal data class HistoryVisit(val address: String, val title: String, val visitedAtMillis: Long)

/** Local rows win; shared rows only fill in addresses this device never
 *  visited. Addresses compare exactly — URL paths are case-sensitive — and
 *  the merged list is newest first. */
internal fun mergeHistory(
    local: List<HistoryVisit>,
    shared: List<HistoryVisit>,
    limit: Int,
): List<HistoryVisit> {
    val known = local.mapTo(mutableSetOf()) { it.address }
    val merged = local.toMutableList()
    shared.forEach { visit ->
        if (known.add(visit.address)) merged += visit
    }
    return merged.sortedByDescending { it.visitedAtMillis }.take(limit.coerceAtLeast(0))
}

private fun BrowserHistoryItem.toVisit(): HistoryVisit =
    HistoryVisit(address, title, visitedAtUnixSeconds * 1000)
