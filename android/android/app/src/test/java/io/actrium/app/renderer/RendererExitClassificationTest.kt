package io.actrium.app.renderer

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import org.junit.Assert.assertEquals
import org.junit.Test

class RendererExitClassificationTest {

    private val foreground = ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND
    private val cached = ActivityManager.RunningAppProcessInfo.IMPORTANCE_CACHED

    // Signal numbers are stable across Android releases; keep the tests
    // independent of OsConstants initialization.
    private val sigkill = 9
    private val sigsegv = 11

    @Test
    fun missingRecordIsCrashed() {
        // A real crash can race the exit-record write: a missing record must
        // not be treated as a reclaim.
        assertEquals(
            RendererExitKind.CRASHED,
            classifyRendererExit(null, sigkill, cached),
        )
    }

    @Test
    fun unknownReasonUsesImportance() {
        // MIUI records background kills as REASON_UNKNOWN before filling in
        // the reason; cached importance still identifies a reclaim.
        assertEquals(
            RendererExitKind.RECLAIMED,
            classifyRendererExit(ApplicationExitInfo.REASON_UNKNOWN, 0, cached),
        )
        assertEquals(
            RendererExitKind.CRASHED,
            classifyRendererExit(ApplicationExitInfo.REASON_UNKNOWN, 0, foreground),
        )
    }

    @Test
    fun lowMemoryIsReclaimed() {
        assertEquals(
            RendererExitKind.RECLAIMED,
            classifyRendererExit(ApplicationExitInfo.REASON_LOW_MEMORY, 0, foreground),
        )
    }

    @Test
    fun onlySigkillCountsAsReclaimForSignaled() {
        assertEquals(
            RendererExitKind.RECLAIMED,
            classifyRendererExit(ApplicationExitInfo.REASON_SIGNALED, sigkill, cached),
        )
        assertEquals(
            RendererExitKind.CRASHED,
            classifyRendererExit(ApplicationExitInfo.REASON_SIGNALED, sigsegv, cached),
        )
    }

    @Test
    fun otherReasonUsesImportance() {
        assertEquals(
            RendererExitKind.RECLAIMED,
            classifyRendererExit(ApplicationExitInfo.REASON_OTHER, 0, cached),
        )
        assertEquals(
            RendererExitKind.CRASHED,
            classifyRendererExit(ApplicationExitInfo.REASON_OTHER, 0, foreground),
        )
    }

    @Test
    fun rendererFailuresStayCrashed() {
        assertEquals(
            RendererExitKind.CRASHED,
            classifyRendererExit(ApplicationExitInfo.REASON_CRASH, 0, cached),
        )
        assertEquals(
            RendererExitKind.CRASHED,
            classifyRendererExit(ApplicationExitInfo.REASON_CRASH_NATIVE, sigsegv, cached),
        )
        assertEquals(
            RendererExitKind.CRASHED,
            classifyRendererExit(ApplicationExitInfo.REASON_ANR, 0, cached),
        )
        assertEquals(
            RendererExitKind.CRASHED,
            classifyRendererExit(ApplicationExitInfo.REASON_EXCESSIVE_RESOURCE_USAGE, 0, cached),
        )
    }
}
