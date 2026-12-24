package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Test

class AddressBarTextTest {

    @Test
    fun restingShowsThePageNameInsteadOfTheAddress() {
        assertEquals(
            "Example Domain",
            AddressBarText.resting(
                address = "https://example.com/article",
                displayedAddress = "https://example.com/article",
                displayedTitle = "Example Domain",
            ),
        )
        assertEquals(
            "Notes",
            AddressBarText.resting(
                address = "actr://realm.test/notes",
                displayedAddress = "actr://realm.test/notes",
                displayedTitle = "Notes",
            ),
        )
    }

    @Test
    fun restingFallsBackToTheAddressWithoutAName() {
        assertEquals(
            "https://example.com/article",
            AddressBarText.resting(
                address = "https://example.com/article",
                displayedAddress = "https://example.com/article",
                displayedTitle = null,
            ),
        )
        // A title the page reports as blank is no name either.
        assertEquals(
            "https://example.com/article",
            AddressBarText.resting(
                address = "https://example.com/article",
                displayedAddress = "https://example.com/article",
                displayedTitle = "   ",
            ),
        )
        // No tab on screen yet (a navigation in flight).
        assertEquals(
            "https://example.com/article",
            AddressBarText.resting(
                address = "https://example.com/article",
                displayedAddress = null,
                displayedTitle = null,
            ),
        )
    }

    @Test
    fun restingIgnoresTheNameOfAnotherPage() {
        // The content area still shows the previous page while the next one
        // loads; its name must not label the address being opened.
        assertEquals(
            "https://example.com/next",
            AddressBarText.resting(
                address = "https://example.com/next",
                displayedAddress = "https://example.com/previous",
                displayedTitle = "Previous Page",
            ),
        )
    }

    @Test
    fun restingKeepsTheStartPageBlank() {
        assertEquals(
            "",
            AddressBarText.resting(
                address = "",
                displayedAddress = "https://example.com/",
                displayedTitle = "Example Domain",
            ),
        )
    }
}
