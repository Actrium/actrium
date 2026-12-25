package io.actrium.app.home

import java.io.File
import java.io.FileOutputStream
import java.io.OutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ExportDestinationWriterTest {
    private val destination = File.createTempFile("actrium-destination", ".zip").apply {
        writeBytes(EXISTING)
    }

    @After
    fun tearDown() {
        destination.delete()
    }

    private class Harness(
        private val destination: File,
        handler: CoroutineExceptionHandler? = null,
        private val open: (File) -> OutputStream? = { FileOutputStream(it) },
        private val onDone: (ExportDestinationWriter.Outcome) -> Unit = {},
    ) {
        val discarded = mutableListOf<File>()
        val events = mutableListOf<String>()
        val finished = CompletableDeferred<ExportDestinationWriter.Outcome>()

        private val scope = CoroutineScope(
            SupervisorJob() + Dispatchers.Unconfined + (handler ?: CoroutineExceptionHandler { _, _ -> }),
        )
        val writer = ExportDestinationWriter<File>(
            scope = scope,
            io = Dispatchers.Unconfined,
            open = open,
            discard = {
                discarded += it
                events += "discard"
                it.delete()
            },
        )

        fun write(
            prepare: () -> Unit = {},
            copy: (open: () -> OutputStream) -> Unit,
        ) = writer.write(target = destination, prepare = prepare, copy = copy) { outcome ->
            events += "done"
            onDone(outcome)
            finished.complete(outcome)
        }

        fun outcome(): ExportDestinationWriter.Outcome = runBlocking { withTimeout(5_000) { finished.await() } }
    }

    @Test
    fun completedCopyReplacesTheDestination() {
        val harness = Harness(destination)
        harness.write(copy = { open -> open().write(NEW) })
        val outcome = harness.outcome()
        assertTrue(outcome.written)
        assertFalse(outcome.discarded)
        assertTrue(harness.discarded.isEmpty())
        assertArrayEquals(NEW, destination.readBytes())
    }

    @Test
    fun failedCopyDiscardsTheTruncatedDestination() {
        val harness = Harness(destination)
        harness.write(copy = { open ->
            open().write(byteArrayOf(1))
            throw IllegalStateException("The document closed")
        })
        val outcome = harness.outcome()
        assertFalse(outcome.written)
        assertTrue(outcome.discarded)
        assertEquals(listOf(destination), harness.discarded)
        assertEquals(listOf("discard", "done"), harness.events)
        assertFalse(destination.exists())
    }

    @Test
    fun rejectedDestinationKeepsItsOriginalBytes() {
        // A rejected attachment or an unusable destination must never be
        // opened: opening truncates the file the user already had there.
        val harness = Harness(destination)
        harness.write(
            prepare = { error("The document closed") },
            copy = { open -> open() },
        )
        val outcome = harness.outcome()
        assertFalse(outcome.written)
        assertFalse(outcome.discarded)
        assertTrue(harness.discarded.isEmpty())
        assertEquals("The document closed", outcome.error?.message)
        assertArrayEquals(EXISTING, destination.readBytes())
    }

    @Test
    fun destinationThatCannotOpenKeepsItsOriginalBytes() {
        val harness = Harness(destination, open = { null })
        harness.write(copy = { open -> open() })
        val outcome = harness.outcome()
        assertFalse(outcome.written)
        assertFalse(outcome.discarded)
        assertTrue(harness.discarded.isEmpty())
        assertEquals("Could not open the export destination", outcome.error?.message)
        assertArrayEquals(EXISTING, destination.readBytes())
    }

    @Test
    fun callbackFailureCannotDiscardAFinishedDestination() {
        val called = CountDownLatch(1)
        val harness = Harness(
            destination,
            handler = CoroutineExceptionHandler { _, _ -> },
            onDone = {
                called.countDown()
                throw IllegalStateException("the guest is gone")
            },
        )
        harness.write(copy = { open -> open().write(NEW) })
        assertTrue(called.await(5, TimeUnit.SECONDS))
        assertTrue(harness.discarded.isEmpty())
        assertFalse(harness.events.contains("discard"))
        assertArrayEquals(NEW, destination.readBytes())
    }

    @Test
    fun cancelledScopeStillDiscardsAnUnfinishedDestination() {
        val started = CountDownLatch(1)
        val proceed = CountDownLatch(1)
        val discarded = mutableListOf<String>()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        val writer = ExportDestinationWriter<String>(
            scope = scope,
            io = Dispatchers.IO,
            open = { java.io.ByteArrayOutputStream() },
            discard = { target -> discarded += target; true },
        )
        val finished = CompletableDeferred<ExportDestinationWriter.Outcome>()
        writer.write(
            target = "actrium.zip",
            copy = { open ->
                open().write(byteArrayOf(1))
                started.countDown()
                proceed.await(5, TimeUnit.SECONDS)
                throw IllegalStateException("The document closed")
            },
            done = { finished.complete(it) },
        )
        assertTrue(started.await(5, TimeUnit.SECONDS))
        scope.cancel()
        proceed.countDown()
        val outcome = runBlocking { withTimeout(5_000) { finished.await() } }
        assertFalse(outcome.written)
        assertTrue(outcome.discarded)
        assertNotNull(outcome.error)
        assertEquals(listOf("actrium.zip"), discarded)
    }

    private companion object {
        val EXISTING = byteArrayOf(9, 9, 9)
        val NEW = byteArrayOf(1, 2, 3)
    }
}
