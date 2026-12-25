package io.actrium.app.home

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.OutputStream

/**
 * Writes one staged export into the destination the system picker returned.
 *
 * A destination only becomes ours once [open] succeeds, because opening it
 * truncates whatever was there. A target that was never opened (a rejected
 * attachment, an existing document picked for replacement) is left untouched.
 * When opening succeeded but copying did not finish, the unfinished document
 * is discarded; that cleanup runs even when the hosting scope was cancelled
 * mid-copy, and the completion callback runs after cleanup so a callback
 * failure can never remove a finished file.
 */
internal class ExportDestinationWriter<T>(
    private val scope: CoroutineScope,
    private val io: CoroutineDispatcher,
    private val open: (T) -> OutputStream?,
    private val discard: (T) -> Boolean,
) {
    class Outcome(
        val written: Boolean,
        val discarded: Boolean,
        val error: Throwable?,
    )

    fun write(
        target: T,
        prepare: () -> Unit = {},
        copy: (openStream: () -> OutputStream) -> Unit,
        done: (Outcome) -> Unit,
    ) {
        scope.launch {
            var opened = false
            var completed = false
            var error: Throwable? = null
            try {
                prepare()
                withContext(io) {
                    copy {
                        val stream = open(target) ?: error("Could not open the export destination")
                        opened = true
                        stream
                    }
                    completed = true
                }
            } catch (failure: Exception) {
                error = failure
            }
            val discarded = if (opened && !completed) {
                withContext(NonCancellable + io) { discard(target) }
            } else {
                false
            }
            done(Outcome(completed, discarded, error))
        }
    }
}
