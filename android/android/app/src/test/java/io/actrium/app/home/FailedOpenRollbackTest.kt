package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Test

class FailedOpenRollbackTest {
    @Test
    fun stillOpenWebTabKeepsItsAddressAfterAFailedOpen() {
        assertEquals(
            "https://example.com/page",
            failedOpenRollbackAddress(
                webTabStillOpen = true,
                webAddress = "https://example.com/page",
                restoredGuestAddress = "",
            ),
        )
    }

    @Test
    fun closedWebTabFallsBackToTheRestoredGuestAddress() {
        assertEquals(
            "actr://example.chat/app-123",
            failedOpenRollbackAddress(
                webTabStillOpen = false,
                webAddress = "https://example.com/page",
                restoredGuestAddress = "actr://example.chat/app-123",
            ),
        )
    }

    @Test
    fun blankContentClearsTheBar() {
        assertEquals(
            "",
            failedOpenRollbackAddress(
                webTabStillOpen = false,
                webAddress = "https://example.com/page",
                restoredGuestAddress = "",
            ),
        )
    }
}
