package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Test

class HistoryMergeTest {

    private fun visit(address: String, title: String = address, at: Long): HistoryVisit =
        HistoryVisit(address, title, at)

    @Test
    fun localRowsWinOverSharedCopies() {
        val local = listOf(visit("https://example.com/", "Local title", at = 1_000))
        val shared = listOf(
            visit("https://EXAMPLE.com/", "Synced title", at = 2_000),
            visit("https://other.example/", at = 1_500),
        )

        val merged = mergeHistory(local, shared, limit = 10)

        assertEquals(
            listOf("https://other.example/", "https://example.com/"),
            merged.map { it.address },
        )
        assertEquals("Local title", merged.last().title)
    }

    @Test
    fun mergesRealmVisitsWithSharedWebHistory() {
        val local = listOf(visit("actr://afp-dev.askaway/notes", "Notes", at = 3_000))
        val shared = listOf(visit("https://example.com/", "Example", at = 2_000))

        val merged = mergeHistory(local, shared, limit = 10)

        assertEquals(listOf("actr://afp-dev.askaway/notes", "https://example.com/"), merged.map { it.address })
    }

    @Test
    fun sortsNewestFirstAndHonorsLimit() {
        val local = listOf(
            visit("https://a.example/", at = 1_000),
            visit("https://c.example/", at = 5_000),
        )
        val shared = listOf(
            visit("https://b.example/", at = 3_000),
            visit("https://b.example/", at = 4_000),
        )

        val merged = mergeHistory(local, shared, limit = 3)

        assertEquals(
            listOf("https://c.example/", "https://b.example/", "https://a.example/"),
            merged.map { it.address },
        )
    }
}
