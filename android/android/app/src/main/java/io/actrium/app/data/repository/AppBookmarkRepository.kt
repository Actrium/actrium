package io.actrium.app.data.repository

import android.content.Context
import android.database.Cursor
import android.database.sqlite.SQLiteDatabase
import io.actrium.app.data.database.AppLocalDatabase
import io.actrium.app.rust.ActriumCore
import io.actrium.app.rust.CoreBookmarkInfo
import io.actrium.app.rust.CoreSqlValueInfo
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

data class AppBookmarkItem(
    val id: String,
    val title: String,
    val address: String,
    val createdAtUnixSeconds: Long
)

/**
 * App-local bookmarks for targets the shared browser-storage store does not
 * accept — Realm pages (`actr://…`) and other non-web addresses. Mirrors the
 * macOS/iOS `BookmarkRepository` over the Rust-owned core `bookmarks` schema,
 * so Favorites can list web bookmarks and Realm instances together.
 *
 * Duplicate adds are no-ops (macOS upsert-by-address semantics with the
 * app-local store's first-write-wins rule), so a user-edited title is never
 * overwritten.
 */
internal class AppBookmarkRepository(
    context: Context,
    databaseName: String = AppLocalDatabase.DATABASE_NAME,
) {

    private val database = AppLocalDatabase(context.applicationContext)
    private val sql = ActriumCore.coreBookmarkRepositorySql()

    suspend fun loadAll(): List<AppBookmarkItem> = withContext(Dispatchers.IO) {
        val items = mutableListOf<AppBookmarkItem>()
        runCatching {
            database.readableDatabase.rawQuery(sql.selectAll, null).use { cursor ->
                while (cursor.moveToNext()) {
                    val address = cursor.optionalString("app_url") ?: continue
                    items += AppBookmarkItem(
                        id = cursor.getString(cursor.getColumnIndexOrThrow("id")),
                        title = cursor.getString(cursor.getColumnIndexOrThrow("title")),
                        address = address,
                        createdAtUnixSeconds = cursor.getLong(cursor.getColumnIndexOrThrow("created_at")),
                    )
                }
            }
        }
        items
    }

    /** Adds the bookmark; an address that is already bookmarked is a no-op. */
    suspend fun add(title: String, address: String, favicon: String? = null): Boolean =
        withContext(Dispatchers.IO) {
            val db = database.writableDatabase
            if (idForAddress(db, address) != null) return@withContext true
            val now = System.currentTimeMillis() / 1000
            runCatching {
                db.execSQL(
                    sql.insertBookmark,
                    ActriumCore.coreBookmarkInsertParams(
                        CoreBookmarkInfo(
                            id = UUID.randomUUID().toString(),
                            title = title.ifBlank { address },
                            appUrl = address,
                            appId = null,
                            createdAtSeconds = now,
                            lastUsedAtSeconds = null,
                            publisher = null,
                            notes = null,
                            favicon = favicon,
                        ),
                    ).map { it.toSqlArg() }.toTypedArray(),
                )
            }.isSuccess
        }

    suspend fun delete(address: String): Boolean = withContext(Dispatchers.IO) {
        val db = database.writableDatabase
        val id = runCatching { idForAddress(db, address) }.getOrNull()
            ?: return@withContext false
        runCatching { db.execSQL(sql.deleteById, arrayOf<Any?>(id)) }.isSuccess
    }

    suspend fun contains(address: String): Boolean = withContext(Dispatchers.IO) {
        runCatching { idForAddress(database.readableDatabase, address) != null }
            .getOrDefault(false)
    }

    private fun idForAddress(db: SQLiteDatabase, address: String): String? =
        db.rawQuery(sql.selectByAppUrl, arrayOf(address)).use { cursor ->
            if (cursor.moveToFirst()) {
                cursor.getString(cursor.getColumnIndexOrThrow("id"))
            } else {
                null
            }
        }
}

private fun Cursor.optionalString(column: String): String? {
    val index = getColumnIndexOrThrow(column)
    return if (isNull(index)) null else getString(index)
}

/** Binds a Rust-described SQL value onto Android's raw statement API. */
private fun CoreSqlValueInfo.toSqlArg(): Any? = when (kind) {
    "text" -> text
    "integer" -> integer
    "real" -> real
    else -> null
}
