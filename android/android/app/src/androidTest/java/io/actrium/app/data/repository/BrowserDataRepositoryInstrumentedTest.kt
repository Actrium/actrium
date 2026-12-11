package io.actrium.app.data.repository

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import io.actrium.app.data.database.BrowserStorageDatabase
import io.actrium.app.rust.ActriumCore
import java.io.File
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class BrowserDataRepositoryInstrumentedTest {
    private val context: Context
        get() = ApplicationProvider.getApplicationContext()

    @After
    fun cleanUp() {
        deleteDatabaseFiles()
    }

    @Test
    fun recordVisitStoresHttpPagesAndSkipsInternalSchemes() = runBlocking {
        val mutations = AtomicInteger(0)
        val repository = BrowserDataRepository(
            BrowserStorageDatabase.createAtPath(databaseFile().absolutePath),
        ) { mutations.incrementAndGet() }

        repository.recordVisit("Example", "https://example.com/article")
        repository.recordVisit("  ", "https://blank-title.example/")
        repository.recordVisit("Blank", "about:blank")
        repository.recordVisit("History", "about:history")
        repository.recordVisit("Realm", "actr://realm.example/echo")

        val history = repository.loadRecentHistory()
        assertEquals(2, history.size)
        assertEquals("Example", history.first { it.address == "https://example.com/article" }.title)
        assertEquals("blank-title.example", history.first { it.address == "https://blank-title.example/" }.title)
        assertEquals(2, mutations.get())
    }

    @Test
    fun upsertBookmarkKeepsIdentityAndSchedulesSync() = runBlocking {
        val mutations = AtomicInteger(0)
        val repository = BrowserDataRepository(
            BrowserStorageDatabase.createAtPath(databaseFile().absolutePath),
        ) { mutations.incrementAndGet() }

        assertTrue(repository.upsertBookmark("First", "https://example.com/page"))
        val original = repository.loadBookmarks().single()
        assertEquals("user", original.ownerKind)
        assertEquals("", original.ownerId)

        delay(1100)
        assertTrue(repository.upsertBookmark("Renamed", "https://example.com/page"))
        val updated = repository.loadBookmarks().single()
        assertEquals(original.id, updated.id)
        assertEquals(original.createdAtUnixSeconds, updated.createdAtUnixSeconds)
        assertEquals("Renamed", updated.title)
        assertTrue(updated.updatedAtUnixSeconds >= original.updatedAtUnixSeconds)

        assertFalse(repository.upsertBookmark("About", "about:bookmarks"))
        assertFalse(repository.upsertBookmark("Realm", "actr://realm.example/echo"))
        assertEquals(2, mutations.get())

        assertTrue(repository.deleteBookmark("https://example.com/page"))
        assertTrue(repository.loadBookmarks().isEmpty())
        assertEquals(3, mutations.get())
    }

    private fun deleteDatabaseFiles() {
        context.deleteDatabase(ActriumCore.browserStorageDatabaseName())
        val file = databaseFile()
        listOf(file, File("${file.absolutePath}-shm"), File("${file.absolutePath}-wal")).forEach {
            it.delete()
        }
    }

    private fun databaseFile(): File =
        context.getDatabasePath(ActriumCore.browserStorageDatabaseName())
}
