package io.actrium.app.renderer

import android.view.View
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class GuestSurfaceContainerInstrumentedTest {
    @Test
    fun firstOpenInstallsGuestInsideSurfaceRoot() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val initialGuest = View(context)

        val container = GuestSurfaceContainer.create(context, initialGuest)

        assertEquals(1, container.childCount)
        assertSame(initialGuest, container.getChildAt(0))
        assertSame(container, initialGuest.parent)
    }

    @Test
    fun sameTabRefreshDisplaysCandidateAndDetachesPreviousGuest() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val previousGuest = View(context)
        val candidateGuest = View(context)
        val container = GuestSurfaceContainer.create(context, previousGuest)

        GuestSurfaceContainer.swap(container, previousGuest, candidateGuest)

        assertEquals(1, container.childCount)
        assertSame(candidateGuest, container.getChildAt(0))
        assertSame(container, candidateGuest.parent)
        assertNull(previousGuest.parent)
    }
}
