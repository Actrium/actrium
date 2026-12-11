package io.actrium.app.home

import android.content.ContentResolver
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.system.StructStat
import android.webkit.MimeTypeMap
import java.io.Closeable
import java.io.File
import java.io.FileDescriptor
import java.io.IOException
import java.util.UUID

/**
 * A document-scoped reference to a single file the user selected.
 *
 * Mirrors the macOS RendererLocalFile semantics: the host owns an open file
 * descriptor, exposes only metadata through the contract, and validates that
 * the file has not changed before every read. References are released either
 * explicitly or when the owning tab reloads or closes.
 *
 * SAF document Uris keep the transient picker grant and an open
 * ParcelFileDescriptor; no persistable grant is taken because the reference
 * never reopens the Uri. Photo-picker Uris cannot be persisted, and cloud
 * providers may hand back non-seekable pipe descriptors, so both are spooled
 * into a private cache file up front and held open like any other reference.
 */
class GuestSelectedFile private constructor(
    val fileId: UUID,
    val name: String,
    val size: Long,
    val type: String,
    private val descriptor: ParcelFileDescriptor,
    private val initialStat: StructStat,
    private val temporaryCopy: File?,
) : Closeable {

    @Throws(IOException::class)
    fun read(offset: Long, count: Int): ByteArray {
        checkUnchanged()
        val data = readAt(descriptor.fileDescriptor, offset, size, count)
        checkUnchanged()
        return data
    }

    /** Duplicate the descriptor so an in-flight read survives release(). */
    fun borrow(): ParcelFileDescriptor = ParcelFileDescriptor(descriptor)

    private fun checkUnchanged() {
        val current = Os.fstat(descriptor.fileDescriptor)
        check(current.st_size == initialStat.st_size &&
            current.st_mtim.tv_sec == initialStat.st_mtim.tv_sec &&
            current.st_mtim.tv_nsec == initialStat.st_mtim.tv_nsec) {
            "The selected file changed. Select it again"
        }
    }

    override fun close() {
        runCatching { descriptor.close() }
        temporaryCopy?.delete()
    }

    companion object {
        private const val MIME_FALLBACK = ""

        /**
         * Open a SAF document Uri as a reference. Falls back to spooling into
         * [directory] when the provider returns a pipe or hides the byte size.
         */
        fun openDocument(
            resolver: ContentResolver,
            uri: Uri,
            directory: File,
        ): GuestSelectedFile {
            val name = displayName(resolver, uri)
            val type = resolver.getType(uri) ?: mimeFromName(name)
            val descriptor = resolver.openFileDescriptor(uri, "r")
                ?: throw IOException("The selected file is unavailable")
            try {
                val stat = Os.fstat(descriptor.fileDescriptor)
                if (!OsConstants.S_ISREG(stat.st_mode) ||
                    (stat.st_size == 0L && reportedSize(resolver, uri) != 0L)
                ) {
                    descriptor.close()
                    return copyToCache(resolver, uri, directory, name, type)
                }
                return GuestSelectedFile(
                    fileId = UUID.randomUUID(),
                    name = name,
                    size = stat.st_size,
                    type = type,
                    descriptor = descriptor,
                    initialStat = stat,
                    temporaryCopy = null,
                )
            } catch (e: Exception) {
                runCatching { descriptor.close() }
                throw e
            }
        }

        /** Open a cached attachment file for a bounded borrow. */
        fun openCached(file: File): ParcelFileDescriptor =
            ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)

        /**
         * Materialize a Uri into a private cache file. The photo-picker grant
         * is transient, and pipe-backed SAF providers cannot be pread.
         */
        fun copyToCache(
            resolver: ContentResolver,
            uri: Uri,
            directory: File,
            name: String = displayName(resolver, uri),
            type: String = resolver.getType(uri) ?: mimeFromName(name),
        ): GuestSelectedFile {
            if (!directory.isDirectory && !directory.mkdirs()) {
                throw IOException("Could not create the attachment cache")
            }
            val target = File(directory, UUID.randomUUID().toString())
            return try {
                resolver.openInputStream(uri)?.use { input ->
                    target.outputStream().use { output -> input.copyTo(output) }
                } ?: throw IOException("Could not read a selected item")
                val descriptor = ParcelFileDescriptor.open(target, ParcelFileDescriptor.MODE_READ_ONLY)
                try {
                    val stat = Os.fstat(descriptor.fileDescriptor)
                    GuestSelectedFile(
                        fileId = UUID.randomUUID(),
                        name = name,
                        size = stat.st_size,
                        type = type,
                        descriptor = descriptor,
                        initialStat = stat,
                        temporaryCopy = target,
                    )
                } catch (e: Exception) {
                    runCatching { descriptor.close() }
                    throw e
                }
            } catch (e: Exception) {
                target.delete()
                throw e
            }
        }

        @Throws(IOException::class)
        fun readAt(fd: FileDescriptor, offset: Long, size: Long, count: Int): ByteArray {
            require(offset in 0..size) { "Invalid selected file read offset" }
            require(count >= 0) { "Invalid selected file read count" }
            val wanted = minOf(count.toLong(), size - offset).toInt()
            if (wanted == 0) return ByteArray(0)
            val buffer = ByteArray(wanted)
            var total = 0
            while (total < wanted) {
                val received = try {
                    Os.pread(fd, buffer, total, wanted - total, offset + total)
                } catch (e: ErrnoException) {
                    if (e.errno == OsConstants.EINTR) continue
                    throw e
                }
                if (received <= 0) break
                total += received
            }
            check(total == wanted) { "The selected file changed during the read" }
            return buffer
        }

        private fun displayName(resolver: ContentResolver, uri: Uri): String {
            resolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) cursor.getString(0) else null
            }?.takeIf { it.isNotBlank() }?.let { return it }
            return "attachment"
        }

        private fun reportedSize(resolver: ContentResolver, uri: Uri): Long? {
            return resolver.query(
                uri,
                arrayOf(OpenableColumns.SIZE),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst() && !cursor.isNull(0)) cursor.getLong(0) else null
            }
        }

        private fun mimeFromName(name: String): String {
            val extension = name.substringAfterLast('.', "").lowercase()
            if (extension.isEmpty()) return MIME_FALLBACK
            return MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) ?: MIME_FALLBACK
        }
    }
}
