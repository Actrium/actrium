package io.actrium.app.home

import java.io.File
import java.io.RandomAccessFile
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class GuestExportTest {
    @Test
    fun destinationAliasingSourceCannotTruncateBeforeRead() {
        val source = File.createTempFile("source", ".bin")
        val temp = File.createTempFile("spool", ".bin")
        try {
            val bytes = ByteArray(300000) { it.toByte() }
            source.writeBytes(bytes)
            RandomAccessFile(temp, "rw").use { spool ->
                stageReference(spool, { spool.write(source.readBytes()) }, { source.outputStream() })
                assertArrayEquals(bytes, source.readBytes())
            }
            assertThrows(IllegalStateException::class.java) {
                RandomAccessFile(temp, "rw").use { spool ->
                    stageReference(spool, { error("read failed") }, { source.outputStream() })
                }
            }
            assertArrayEquals(bytes, source.readBytes())
        } finally {
            source.delete()
            temp.delete()
        }
    }
}
