package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Test

class HistoryMergeTest {

    private fun visit(address: String, title: String = address, at: Long): HistoryVisit =
        HistoryVisit(address, title, at)

    @Test
    fun webPagesSyncAndRealmFrontsStayLocal() {
        assertEquals(HistoryTarget.SHARED, historyTargetForScheme("https"))
        assertEquals(HistoryTarget.SHARED, historyTargetForScheme("HTTP"))
        assertEquals(HistoryTarget.LOCAL, historyTargetForScheme("actr"))
        assertEquals(HistoryTarget.NONE, historyTargetForScheme("about"))
        assertEquals(HistoryTarget.NONE, historyTargetForScheme("file"))
        assertEquals(HistoryTarget.NONE, historyTargetForScheme(null))
    }

    @Test
    fun caseSensitivePathsStayDistinct() {
        val merged = mergeHistory(
            local = emptyList(),
            shared = listOf(
                visit("https://site.test/Docs", at = 2_000),
                visit("https://site.test/docs", at = 1_000),
            ),
            limit = 10,
        )

        assertEquals(
            listOf("https://site.test/Docs", "https://site.test/docs"),
            merged.map { it.address },
        )
    }

    @Test
    fun exactDuplicatesKeepTheLocalRow() {
        val local = listOf(visit("actr://realm.test/notes", "Local title", at = 1_000))
        val shared = listOf(
            visit("actr://realm.test/notes", "Other title", at = 2_000),
            visit("https://other.example/", at = 1_500),
        )

        val merged = mergeHistory(local, shared, limit = 10)

        assertEquals(
            listOf("https://other.example/", "actr://realm.test/notes"),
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
            visit("actr://realm.test/a", at = 1_000),
            visit("actr://realm.test/c", at = 5_000),
        )
        val shared = listOf(
            visit("https://b.example/", at = 3_000),
            visit("https://b.example/", at = 4_000),
        )

        val merged = mergeHistory(local, shared, limit = 3)

        assertEquals(
            listOf("actr://realm.test/c", "https://b.example/", "actr://realm.test/a"),
            merged.map { it.address },
        )
    }
}
