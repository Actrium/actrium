package io.actrium.app.renderer

import android.app.ActivityManager
import android.app.ApplicationExitInfo

/** Linux SIGKILL, stable across every Android ABI. Kept local so the pure
 *  classifier stays testable on the JVM (OsConstants is stubbed there). */
private const val SIGNAL_KILL = 9

/**
 * Decides whether a renderer exit was an OS reclaim (reload silently) or a
 * renderer failure (show the crash dialog).
 *
 * Kept as a pure function so the policy is unit tested on the JVM:
 * [reason] is an `ApplicationExitInfo.REASON_*` value, [status] the exit
 * status (a signal number for `REASON_SIGNALED`), and [importance] the
 * process importance recorded at exit.
 */
internal fun classifyRendererExit(reason: Int?, status: Int, importance: Int): RendererExitKind {
    // A missing record is unknown, not evidence of a reclaim: a real crash
    // can race the exit-record write.
    if (reason == null) return RendererExitKind.CRASHED
    return when (reason) {
        // MIUI can record the exit before filling in the reason. Cached
        // importance still identifies a background process the OS reclaimed;
        // a foreground/visible process keeps the crash surface.
        ApplicationExitInfo.REASON_UNKNOWN ->
            if (isCached(importance)) RendererExitKind.RECLAIMED else RendererExitKind.CRASHED

        ApplicationExitInfo.REASON_LOW_MEMORY -> RendererExitKind.RECLAIMED

        // Only a SIGKILL is an external kill (LMKD, MIUI). A SIGSEGV/SIGABRT
        // that was not upgraded to REASON_CRASH_NATIVE is a crash.
        ApplicationExitInfo.REASON_SIGNALED ->
            if (status == SIGNAL_KILL) RendererExitKind.RECLAIMED else RendererExitKind.CRASHED

        // A cached process killed for other reasons was background housekeeping.
        ApplicationExitInfo.REASON_OTHER ->
            if (isCached(importance)) RendererExitKind.RECLAIMED else RendererExitKind.CRASHED

        else -> RendererExitKind.CRASHED
    }
}

private fun isCached(importance: Int): Boolean =
    importance >= ActivityManager.RunningAppProcessInfo.IMPORTANCE_SERVICE
