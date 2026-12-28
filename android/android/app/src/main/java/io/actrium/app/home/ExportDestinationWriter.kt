package io.actrium.app.home

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.OutputStream

/**
 * Writes one staged export into the destination the system picker returned.
 *
 * The picker result does not prove the document is new: ACTION_CREATE_DOCUMENT
 * can hand back an existing document the user chose to replace, and some
 * providers stage the replacement while keeping the previous version until the
 * stream closes cleanly. A failed copy therefore never deletes the target; it
 * only reports the failure. Completion is recorded inside the I/O block and the
 * callback runs after it, so a callback failure cannot change the outcome.
 */
internal class ExportDestinationWriter<T>(
    private val scope: CoroutineScope,
    private val io: CoroutineDispatcher,
    private val open: (T) -> OutputStream?,
) {
    class Outcome(
        val written: Boolean,
        val error: Throwable?,
    )

    fun write(
        target: T,
        prepare: () -> Unit = {},
        copy: (openStream: () -> OutputStream) -> Unit,
        done: (Outcome) -> Unit,
    ) {
        scope.launch {
            var completed = false
            var error: Throwable? = null
            try {
                prepare()
                withContext(io) {
                    copy { open(target) ?: error("Could not open the export destination") }
                    completed = true
                }
            } catch (failure: Exception) {
                error = failure
            }
            done(Outcome(completed, error))
        }
    }
}
