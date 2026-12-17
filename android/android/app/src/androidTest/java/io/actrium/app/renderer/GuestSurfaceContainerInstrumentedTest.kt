package io.actrium.app.renderer

import android.os.SystemClock
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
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
    fun firstOpenDisplaysCandidateInEmptySurfaceRoot() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val candidateGuest = View(context)
        val container = GuestSurfaceContainer.create(context)

        GuestSurfaceContainer.swap(container, null, candidateGuest)

        assertEquals(1, container.childCount)
        assertSame(candidateGuest, container.getChildAt(0))
        assertSame(container, candidateGuest.parent)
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

    @Test
    fun tapRequestsPresentationWhileDragAndCancelDoNot() {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        var taps = 0
        val container = GuestSurfaceContainer.create(context, null) { taps += 1 }
        val slop = ViewConfiguration.get(context).scaledTouchSlop.toFloat()

        dispatch(container, MotionEvent.ACTION_DOWN, 100f, 0L)
        dispatch(container, MotionEvent.ACTION_UP, 100f + slop / 2f, 40L)
        assertEquals("a tap must present the frame it committed", 1, taps)

        dispatch(container, MotionEvent.ACTION_DOWN, 100f, 100L)
        dispatch(container, MotionEvent.ACTION_CANCEL, 100f, 140L)
        assertEquals("a cancelled gesture commits nothing to present", 1, taps)

        dispatch(container, MotionEvent.ACTION_DOWN, 100f, 200L)
        dispatch(container, MotionEvent.ACTION_UP, 100f + slop * 4f, 240L)
        assertEquals("a scroll drag presents nothing of its own", 1, taps)

        dispatch(container, MotionEvent.ACTION_DOWN, 100f, 300L)
        dispatch(container, MotionEvent.ACTION_MOVE, 100f + slop * 4f, 310L)
        dispatch(container, MotionEvent.ACTION_UP, 100f + slop / 2f, 350L)
        assertEquals("a drag that returns near its start stays a drag", 1, taps)
    }

    private fun dispatch(container: View, action: Int, x: Float, offsetMs: Long) {
        val downTime = SystemClock.uptimeMillis()
        val event = MotionEvent.obtain(downTime, downTime + offsetMs, action, x, 100f, 0)
        try {
            container.dispatchTouchEvent(event)
        } finally {
            event.recycle()
        }
    }
}
