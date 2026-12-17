package io.actrium.app.data.repository

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class AppBookmarkRepositoryInstrumentedTest {

    private val context: Context
        get() = ApplicationProvider.getApplicationContext()

    @After
    fun cleanUp() {
        context.deleteDatabase(DATABASE_NAME)
        val file = context.getDatabasePath(DATABASE_NAME)
        listOf("-shm", "-wal", "-journal").forEach { suffix ->
            File("${file.absolutePath}$suffix").delete()
        }
    }

    @Test
    fun realmBookmarkRoundTripKeepsTheFirstTitleAndDeletesByAddress() = runBlocking {
        val repository = AppBookmarkRepository(context, DATABASE_NAME)
        val address = "actr://afp-dev.askaway.chat/app-dd0b71f22d7985b5bdfb3c1ea0bd142c"

        assertTrue(repository.add("ds-36-36-3", address))
        val stored = repository.loadAll().single()
        assertEquals("ds-36-36-3", stored.title)
        assertEquals(address, stored.address)
        assertTrue(stored.createdAtUnixSeconds > 0)
        assertTrue(repository.contains(address))

        // A duplicate add is a no-op, so a user-edited title is never lost.
        assertTrue(repository.add("Renamed", address))
        assertEquals("ds-36-36-3", repository.loadAll().single().title)

        assertTrue(repository.delete(address))
        assertTrue(repository.loadAll().isEmpty())
        assertFalse(repository.contains(address))
        assertFalse(repository.delete(address))
    }

    private companion object {
        const val DATABASE_NAME = "app-bookmark-test.db"
    }
}
