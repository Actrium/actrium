package io.actrium.app.home

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import io.actrium.app.renderer.KeelCapabilityRequest
import io.actrium.app.renderer.KeelCapabilityResult
import org.json.JSONObject
import java.util.concurrent.Executors

/** Transactional, origin-scoped storage for the four Keel local-storage methods. */
class GuestLocalStorage(context: Context) : KeelCapabilityBroker.LocalStorage {
    private val executor = Executors.newSingleThreadExecutor()
    private val database = Database(context.applicationContext)

    override fun perform(
        request: KeelCapabilityRequest,
        operation: String,
        input: JSONObject,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        executor.execute {
            try {
                val profile = request.profileJson?.let { JSONObject(it) }
                val frontType = profile?.optString("frontType")?.takeIf { it.isNotEmpty() }
                    ?: request.fingerprint
                val origin = "${request.fingerprint}|$frontType"
                val result = when (operation) {
                    "getItem" -> get(origin, input.getString("key"))
                    "setItem" -> {
                        set(origin, input.getString("key"), input.getString("value"))
                        "null"
                    }
                    "removeItem" -> {
                        val key = input.getString("key")
                        validateKey(key)
                        database.writableDatabase.delete(TABLE, "origin = ? AND key = ?", arrayOf(origin, key))
                        "null"
                    }
                    "replaceItems" -> {
                        replace(origin, input)
                        "null"
                    }
                    else -> error("Unsupported local storage operation")
                }
                completion(KeelCapabilityResult.success(result))
            } catch (e: Exception) {
                completion(KeelCapabilityResult.failure(e.message ?: "Local storage operation failed"))
            }
        }
    }

    fun close() {
        executor.execute { database.close() }
        executor.shutdown()
    }

    private fun get(origin: String, key: String): String {
        validateKey(key)
        return database.writableDatabase.query(
            TABLE, arrayOf("value"), "origin = ? AND key = ?", arrayOf(origin, key),
            null, null, null,
        ).use { cursor ->
            if (cursor.moveToFirst()) JSONObject.quote(cursor.getString(0)) else "null"
        }
    }

    private fun set(origin: String, key: String, value: String) {
        validateKey(key)
        validateValue(value)
        val db = database.writableDatabase
        db.beginTransaction()
        try {
            put(db, origin, key, value)
            checkQuota(db, origin)
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
    }

    private fun replace(origin: String, input: JSONObject) {
        val key = input.getString("key")
        validateKey(key)
        val replacement = input.getJSONObject("replacement")
        val expected = if (replacement.isNull("expected")) null else replacement.getString("expected")
        if (expected != null) validateValue(expected)
        val removals = replacement.getJSONArray("remove")
        val writes = replacement.getJSONArray("set")
        require(removals.length() <= MAX_BATCH_ITEMS && writes.length() <= MAX_BATCH_ITEMS) {
            "The local storage replacement exceeds 1024 operations"
        }
        val remove = (0 until removals.length()).map { removals.getString(it).also(::validateKey) }
        val set = (0 until writes.length()).map { index ->
            val item = writes.getJSONObject(index)
            item.getString("key").also(::validateKey) to item.getString("value").also(::validateValue)
        }
        val db = database.writableDatabase
        db.beginTransaction()
        try {
            val actual = db.query(
                TABLE, arrayOf("value"), "origin = ? AND key = ?", arrayOf(origin, key),
                null, null, null,
            ).use { cursor -> if (cursor.moveToFirst()) cursor.getString(0) else null }
            require(actual == expected) { "Local storage replacement conflict: $key" }
            remove.forEach {
                db.delete(TABLE, "origin = ? AND key = ?", arrayOf(origin, it))
            }
            set.forEach { (itemKey, value) -> put(db, origin, itemKey, value) }
            checkQuota(db, origin)
            db.setTransactionSuccessful()
        } finally {
            db.endTransaction()
        }
    }

    private fun put(db: SQLiteDatabase, origin: String, key: String, value: String) {
        val values = ContentValues().apply {
            put("origin", origin)
            put("key", key)
            put("value", value)
            put("value_bytes", value.toByteArray(Charsets.UTF_8).size)
        }
        check(
            db.insertWithOnConflict(TABLE, null, values, SQLiteDatabase.CONFLICT_REPLACE) != -1L,
        ) { "Could not write local storage" }
    }

    private fun checkQuota(db: SQLiteDatabase, origin: String) {
        db.rawQuery(
            "SELECT COUNT(*), COALESCE(SUM(value_bytes), 0) FROM $TABLE WHERE origin = ?",
            arrayOf(origin),
        ).use { cursor ->
            cursor.moveToFirst()
            require(cursor.getInt(0) <= MAX_ENTRIES && cursor.getLong(1) <= MAX_ORIGIN_BYTES) {
                "The local storage origin quota is exhausted"
            }
        }
    }

    private fun validateKey(key: String) {
        require(key.toByteArray(Charsets.UTF_8).size <= MAX_KEY_BYTES) { "The local storage key is too long" }
    }

    private fun validateValue(value: String) {
        require(value.toByteArray(Charsets.UTF_8).size <= MAX_VALUE_BYTES) { "The local storage value is too large" }
    }

    private class Database(context: Context) : SQLiteOpenHelper(context, "keel-local-storage.db", null, 1) {
        override fun onCreate(db: SQLiteDatabase) {
            db.execSQL(
                "CREATE TABLE $TABLE (" +
                    "origin TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, " +
                    "value_bytes INTEGER NOT NULL, PRIMARY KEY(origin, key))",
            )
        }

        override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) = Unit
    }

    companion object {
        private const val TABLE = "entries"
        private const val MAX_KEY_BYTES = 1024
        private const val MAX_VALUE_BYTES = 64 * 1024
        private const val MAX_BATCH_ITEMS = 1024
        private const val MAX_ENTRIES = 1024
        private const val MAX_ORIGIN_BYTES = 1024 * 1024
    }
}
