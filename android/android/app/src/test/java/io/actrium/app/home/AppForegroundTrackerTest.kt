package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Test

class AppForegroundTrackerTest {
    @Test
    fun intraAppActivitySwitchDoesNotTriggerBackground() {
        val tracker = AppForegroundTracker()
        val events = mutableListOf<String>()
        tracker.addListener(
            AppForegroundTracker.Listener(
                onForeground = { events.add("foreground") },
                onBackground = { events.add("background") },
            ),
        )

        tracker.onActivityStarted(1)
        tracker.onActivityStarted(2)
        tracker.onActivityStopped(1, isChangingConfigurations = false)

        assertEquals(emptyList<String>(), events)
    }

    @Test
    fun backgroundAndResumeNotifyActiveListenersOnce() {
        val tracker = AppForegroundTracker()
        val tabA = mutableListOf<String>()
        val tabB = mutableListOf<String>()
        val listenerA = AppForegroundTracker.Listener(
            onForeground = { tabA.add("fg") },
            onBackground = { tabA.add("bg") },
        )
        val listenerB = AppForegroundTracker.Listener(
            onForeground = { tabB.add("fg") },
            onBackground = { tabB.add("bg") },
        )
        tracker.addListener(listenerA)
        tracker.addListener(listenerB)

        tracker.onActivityStarted(10)
        tracker.onActivityStopped(10, isChangingConfigurations = false)
        // Duplicate stop must not re-emit background.
        tracker.onActivityStopped(10, isChangingConfigurations = false)
        tracker.onActivityStarted(10)

        // Closing tab A stops delivery to tab A while tab B keeps receiving transitions.
        tracker.removeListener(listenerA)
        tracker.onActivityStopped(10, isChangingConfigurations = false)
        tracker.onActivityStarted(10)

        assertEquals(listOf("bg", "fg"), tabA)
        assertEquals(listOf("bg", "fg", "bg", "fg"), tabB)
    }

    @Test
    fun configurationChangeDoesNotTriggerBackgroundOrForeground() {
        val tracker = AppForegroundTracker()
        val events = mutableListOf<String>()
        tracker.addListener(
            AppForegroundTracker.Listener(
                onForeground = { events.add("fg") },
                onBackground = { events.add("bg") },
            ),
        )

        tracker.onActivityStarted(1)
        tracker.onActivityStopped(1, isChangingConfigurations = true)
        tracker.onActivityStarted(2)

        assertEquals(emptyList<String>(), events)
    }
}
