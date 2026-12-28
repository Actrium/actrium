package io.actrium.app.home

import java.io.ByteArrayOutputStream
import java.io.File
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

    /**
     * Models providers that stage the replacement: bytes only reach the
     * document when the stream closes cleanly, so an interrupted copy keeps the
     * previous version.
     */
    private class StagingOutputStream(private val destination: File) : OutputStream() {
        private val staged = ByteArrayOutputStream()

        override fun write(b: Int) = staged.write(b)

        override fun write(b: ByteArray, off: Int, len: Int) = staged.write(b, off, len)

        override fun close() {
            destination.writeBytes(staged.toByteArray())
        }
    }

    private class Harness(
        private val destination: File,
        handler: CoroutineExceptionHandler? = null,
        private val open: (File) -> OutputStream? = { StagingOutputStream(it) },
        private val onDone: (ExportDestinationWriter.Outcome) -> Unit = {},
    ) {
        private val scope = CoroutineScope(
            SupervisorJob() + Dispatchers.Unconfined + (handler ?: CoroutineExceptionHandler { _, _ -> }),
        )
        private val writer = ExportDestinationWriter<File>(
            scope = scope,
            io = Dispatchers.Unconfined,
            open = open,
        )
        private val finished = CompletableDeferred<ExportDestinationWriter.Outcome>()

        fun write(
            prepare: () -> Unit = {},
            copy: (open: () -> OutputStream) -> Unit,
        ) = writer.write(target = destination, prepare = prepare, copy = copy) { outcome ->
            onDone(outcome)
            finished.complete(outcome)
        }

        fun outcome(): ExportDestinationWriter.Outcome = runBlocking { withTimeout(5_000) { finished.await() } }
    }

    @Test
    fun completedCopyReplacesTheDestination() {
        val harness = Harness(destination)
        harness.write(copy = { open -> open().use { it.write(NEW) } })
        val outcome = harness.outcome()
        assertTrue(outcome.written)
        assertArrayEquals(NEW, destination.readBytes())
    }

    @Test
    fun failedFirstWriteLeavesTheOriginalDocumentIntact() {
        // The picker can return an existing document for replacement. A write
        // that fails before the provider commits any bytes must not delete or
        // truncate the document the user already had.
        val harness = Harness(destination)
        harness.write(copy = { open ->
            val stream = open()
            stream.write(NEW)
            throw IllegalStateException("The provider rejected the write")
        })
        val outcome = harness.outcome()
        assertFalse(outcome.written)
        assertNotNull(outcome.error)
        assertTrue(destination.exists())
        assertArrayEquals(EXISTING, destination.readBytes())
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
        assertEquals("The document closed", outcome.error?.message)
        assertArrayEquals(EXISTING, destination.readBytes())
    }

    @Test
    fun destinationThatCannotOpenKeepsItsOriginalBytes() {
        val harness = Harness(destination, open = { null })
        harness.write(copy = { open -> open() })
        val outcome = harness.outcome()
        assertFalse(outcome.written)
        assertEquals("Could not open the export destination", outcome.error?.message)
        assertArrayEquals(EXISTING, destination.readBytes())
    }

    @Test
    fun callbackFailureLeavesAFinishedDestinationIntact() {
        val called = CountDownLatch(1)
        val harness = Harness(
            destination,
            handler = CoroutineExceptionHandler { _, _ -> },
            onDone = {
                called.countDown()
                throw IllegalStateException("the guest is gone")
            },
        )
        harness.write(copy = { open -> open().use { it.write(NEW) } })
        assertTrue(called.await(5, TimeUnit.SECONDS))
        assertArrayEquals(NEW, destination.readBytes())
    }

    @Test
    fun cancelledScopeMidCopyLeavesTheOriginalDocumentIntact() {
        val started = CountDownLatch(1)
        val proceed = CountDownLatch(1)
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        val writer = ExportDestinationWriter<File>(
            scope = scope,
            io = Dispatchers.IO,
            open = { StagingOutputStream(it) },
        )
        val finished = CompletableDeferred<ExportDestinationWriter.Outcome>()
        writer.write(
            target = destination,
            copy = { open ->
                val stream = open()
                stream.write(NEW)
                started.countDown()
                proceed.await(5, TimeUnit.SECONDS)
                throw IllegalStateException("The activity was destroyed")
            },
            done = { finished.complete(it) },
        )
        assertTrue(started.await(5, TimeUnit.SECONDS))
        scope.cancel()
        proceed.countDown()
        val outcome = runBlocking { withTimeout(5_000) { finished.await() } }
        assertFalse(outcome.written)
        assertArrayEquals(EXISTING, destination.readBytes())
    }

    private companion object {
        val EXISTING = byteArrayOf(9, 9, 9)
        val NEW = byteArrayOf(1, 2, 3)
    }
}
