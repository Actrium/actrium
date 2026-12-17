package io.actrium.app.data.database

import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import io.actrium.app.rust.ActriumCore

/**
 * The app-local SQLite database (bookmarks, tags, history), the Android twin
 * of the macOS/iOS app-local database. It sits beside the shared
 * browser-storage database so Realm (`actr://…`) bookmarks have a home the
 * browser schema deliberately does not accept.
 *
 * The schema statements come from Rust and are replayed on every open with
 * failures tolerated: migration statements are not idempotent on a fresh
 * database (the v2 column rename fails when the old column never existed),
 * and hosts must apply a newer core schema without waiting for a helper
 * version bump.
 */
internal class AppLocalDatabase(
    context: Context,
    databaseName: String = DATABASE_NAME,
) : SQLiteOpenHelper(
    context.applicationContext,
    databaseName,
    null,
    ActriumCore.coreSchemaVersion().toInt(),
) {

    override fun onCreate(db: SQLiteDatabase) {
        createTables(db)
    }

    override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) {
        createTables(db)
    }

    override fun onOpen(db: SQLiteDatabase) {
        super.onOpen(db)
        createTables(db)
    }

    private fun createTables(db: SQLiteDatabase) {
        ActriumCore.coreSchemaStatements().forEach { statement ->
            runCatching { db.execSQL(statement) }
        }
    }

    companion object {
        const val DATABASE_NAME = "actrium.db"
    }
}
