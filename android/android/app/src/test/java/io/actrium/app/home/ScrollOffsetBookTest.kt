package io.actrium.app.home

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ScrollOffsetBookTest {

    @Test
    fun coldStartRestoreCarriesSavedOffsetsIntoReplacementProfile() {
        val sessionTab = JSONObject()
            .put("tabId", "chat")
            .put("address", "actr://chat")
            .put("scrollOffsets", JSONObject().put("messages", JSONObject().put("x", 0.0).put("y", 420.5)))
        val restored = ScrollOffsetBook.fromJson(sessionTab.optJSONObject("scrollOffsets"))

        val carried = GuestTabRestore.offsetsForLoad(
            existingAddress = "actr://chat",
            existingIsLoaded = false,
            existingOffsets = restored,
            targetAddress = "actr://chat",
        )

        assertNotNull(carried)
        val profile = JSONObject(
            GuestTabRestore.profileWithOffsets("""{"entry":"main"}""", carried!!),
        )
        assertEquals("main", profile.getString("entry"))
        assertEquals(420.5, profile.getJSONObject("scrollOffsets").getJSONObject("messages").getDouble("y"), 0.0)
    }

    @Test
    fun liveReloadOrDifferentAddressResetsScrollOffsets() {
        val offsets = ScrollOffsetBook(mapOf("messages" to ScrollOffset(0.0, 100.0)))
        assertNull(
            GuestTabRestore.offsetsForLoad("actr://chat", existingIsLoaded = true, offsets, "actr://chat"),
        )
        assertNull(
            GuestTabRestore.offsetsForLoad("actr://chat", existingIsLoaded = false, offsets, "actr://other"),
        )
        assertNull(
            GuestTabRestore.offsetsForLoad(null, existingIsLoaded = true, null, "actr://chat"),
        )
    }

    @Test
    fun capsContainersPerTabAndEvictsEldestEntry() {
        val book = ScrollOffsetBook()
        repeat(ScrollOffsetBook.MAX_CONTAINERS) { index ->
            assertTrue(book.put("container-$index", ScrollOffset(0.0, index.toDouble())))
        }
        assertEquals(ScrollOffsetBook.MAX_CONTAINERS, book.size)

        book.put("container-${ScrollOffsetBook.MAX_CONTAINERS}", ScrollOffset(0.0, 99.0))
        assertEquals(ScrollOffsetBook.MAX_CONTAINERS, book.size)
        assertNull(book["container-0"])
        assertNotNull(book["container-${ScrollOffsetBook.MAX_CONTAINERS}"])
    }

    @Test
    fun readingAnEntryRefreshesItsLruPosition() {
        val book = ScrollOffsetBook()
        repeat(ScrollOffsetBook.MAX_CONTAINERS) { index ->
            book.put("container-$index", ScrollOffset(0.0, index.toDouble()))
        }
        assertEquals(0.0, book["container-0"]?.y ?: -1.0, 0.0)

        book.put("overflow", ScrollOffset(0.0, 99.0))
        assertNotNull(book["container-0"])
        assertNull(book["container-1"])
    }

    @Test
    fun rejectsInvalidIdsAndNonFiniteCoordinates() {
        val book = ScrollOffsetBook()
        assertFalse(book.put("", ScrollOffset(0.0, 10.0)))
        assertFalse(book.put("   ", ScrollOffset(0.0, 10.0)))
        assertFalse(book.put("k".repeat(ScrollOffsetBook.MAX_KEY_LENGTH + 1), ScrollOffset(0.0, 10.0)))
        assertFalse(book.put("nan-x", ScrollOffset(Double.NaN, 10.0)))
        assertFalse(book.put("inf-y", ScrollOffset(10.0, Double.POSITIVE_INFINITY)))
        assertEquals(0, book.size)
    }

    @Test
    fun unchangedOffsetDoesNotReportAChange() {
        val book = ScrollOffsetBook()
        assertTrue(book.put("messages", ScrollOffset(0.0, 20.0)))
        assertFalse(book.put("messages", ScrollOffset(0.0, 20.0)))
        assertTrue(book.put("messages", ScrollOffset(0.0, 21.0)))
    }

    @Test
    fun jsonRestoreDropsMalformedValuesAndBoundsContainerCount() {
        val json = JSONObject()
        repeat(40) { index ->
            json.put("c$index", JSONObject().put("x", 0.0).put("y", index.toDouble()))
        }
        json.put("bad", JSONObject().put("x", "nope").put("y", 1.0))
        json.put("partial", JSONObject().put("x", 5.0))

        val book = ScrollOffsetBook.fromJson(json)
        assertEquals(ScrollOffsetBook.MAX_CONTAINERS, book.size)
        assertNull(book["bad"])
        assertNull(book["partial"])
    }

    @Test
    fun snapshotIsImmutableAfterLaterUpdates() {
        val book = ScrollOffsetBook(mapOf("a" to ScrollOffset(0.0, 1.0)))
        val snapshot = book.snapshot()
        book.put("a", ScrollOffset(0.0, 2.0))
        book.put("b", ScrollOffset(0.0, 3.0))
        assertEquals(mapOf("a" to ScrollOffset(0.0, 1.0)), snapshot)
    }
}
