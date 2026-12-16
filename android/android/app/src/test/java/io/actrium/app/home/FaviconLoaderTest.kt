package io.actrium.app.home

import android.graphics.Bitmap
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class FaviconLoaderTest {

    @Test
    fun loadInvokesCallbackWhenDownloadFails() {
        val cache = mutableMapOf<String, FaviconLoader.CachedIcon>()
        val callbacks = mutableListOf<Bitmap?>()
        val downloaded = mutableListOf<String>()

        FaviconLoader.load(
            address = "https://example.com/page",
            downloader = { iconUrl ->
                downloaded += iconUrl
                null
            },
            runBackground = { task -> task() },
            postToMain = { task -> task() },
            cache = cache,
            callback = { callbacks += it },
        )

        assertEquals(listOf("https://example.com/favicon.ico"), downloaded)
        assertEquals(1, callbacks.size)
        assertNull(callbacks.single())
        assertEquals(1, cache.size)
    }

    @Test
    fun loadAnswersFromCacheAfterAFailedDownloadWithoutRefetching() {
        val cache = mutableMapOf<String, FaviconLoader.CachedIcon>()
        val callbacks = mutableListOf<Bitmap?>()
        var downloads = 0
        val downloader: (String) -> Bitmap? = {
            downloads += 1
            null
        }

        repeat(2) {
            FaviconLoader.load(
                address = "https://example.com/another",
                downloader = downloader,
                runBackground = { task -> task() },
                postToMain = { task -> task() },
                cache = cache,
                callback = { callbacks += it },
            )
        }

        assertEquals(1, downloads)
        assertEquals(2, callbacks.size)
        assertTrue(callbacks.all { it == null })
    }
}
