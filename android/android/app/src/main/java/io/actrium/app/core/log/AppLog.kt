package io.actrium.app.core.log

import android.util.Log
import io.actrium.app.BuildConfig

/**
 * Central log facade with a level switch.
 *
 *  - Every tag is prefixed with [TAG_PREFIX] ("Actrium.<module>"), so one
 *    logcat filter covers the whole app: `adb logcat -s Actrium.Home:D`
 *  - VERBOSE/DEBUG are debug-build only by default (cheap diagnostics);
 *    INFO and above always log (milestones and failures must stay visible
 *    when triaging user devices). Override via [minLevel] for a debug session.
 *  - Message lambdas are inlined: a disabled level costs no string building.
 */
object AppLog {

    enum class Level(val priority: Int) {
        VERBOSE(Log.VERBOSE),
        DEBUG(Log.DEBUG),
        INFO(Log.INFO),
        WARN(Log.WARN),
        ERROR(Log.ERROR),
    }

    /** Runtime switch; defaults to DEBUG on debug builds, INFO otherwise. */
    @Volatile
    var minLevel: Level = if (BuildConfig.DEBUG) Level.DEBUG else Level.INFO

    /** Forces logging on regardless of build type (e.g. a debug session on a
     *  release build). Reset with [minLevel]. */
    fun enableAll() {
        enabled = true
        minLevel = Level.VERBOSE
    }

    /** Disables every log, including errors (tests, benchmarking). */
    fun disableAll() {
        enabled = false
    }

    @Volatile
    private var enabled = true

    @JvmStatic
    fun v(tag: String, message: () -> String) = log(Level.VERBOSE, tag, null, message)

    @JvmStatic
    fun d(tag: String, message: () -> String) = log(Level.DEBUG, tag, null, message)

    @JvmStatic
    fun i(tag: String, message: () -> String) = log(Level.INFO, tag, null, message)

    @JvmStatic
    fun w(tag: String, error: Throwable? = null, message: () -> String) =
        log(Level.WARN, tag, error, message)

    @JvmStatic
    fun e(tag: String, error: Throwable? = null, message: () -> String) =
        log(Level.ERROR, tag, error, message)

    @JvmStatic
    fun log(level: Level, tag: String, error: Throwable? = null, message: () -> String) {
        if (!enabled || level.priority < minLevel.priority) return
        val fullTag = "$TAG_PREFIX.$tag"
        val text = message()
        when (level) {
            Level.VERBOSE -> Log.v(fullTag, text, error)
            Level.DEBUG -> Log.d(fullTag, text, error)
            Level.INFO -> Log.i(fullTag, text, error)
            Level.WARN -> Log.w(fullTag, text, error)
            Level.ERROR -> Log.e(fullTag, text, error)
        }
    }

    private const val TAG_PREFIX = "Actrium"
}
