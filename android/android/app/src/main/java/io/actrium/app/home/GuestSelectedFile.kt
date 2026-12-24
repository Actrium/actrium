package io.actrium.app.home

import android.content.ContentResolver
import android.content.Context
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.system.StructStat
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import java.io.Closeable
import java.io.File
import java.io.FileDescriptor
import java.io.IOException
import java.io.InputStream
import java.util.UUID

/**
 * A document-scoped reference to a single file the user selected.
 *
 * Mirrors the macOS RendererLocalFile semantics: the host pins a file handle,
 * exposes only metadata through the contract, and validates that the file has
 * not changed before every read. References are released either explicitly or
 * when the owning tab reloads or closes.
 *
 * Each operation opens its own descriptor via [openBorrowed] so release() or
 * closeTab() cannot close the fd underneath an in-flight read or upload.
 * SAF document Uris keep the transient picker grant for the activity lifetime;
 * photo-picker Uris and pipe-backed SAF providers are spooled into a private
 * cache file up front.
 */
class GuestSelectedFile private constructor(
    val fileId: UUID,
    val name: String,
    val size: Long,
    val type: String,
    private val pinned: ParcelFileDescriptor,
    val initialStat: StructStat,
    private val openSource: () -> ParcelFileDescriptor,
    private val temporaryCopy: File?,
    private val documentUri: Uri? = null,
    private val storedFile: File? = null,
) : Closeable {

    /** Open a fresh descriptor validated against the selection-time stat. */
    @Throws(IOException::class)
    fun openBorrowed(): ParcelFileDescriptor {
        val fresh = openSource()
        return try {
            checkUnchanged(fresh.fileDescriptor, initialStat)
            fresh
        } catch (e: Exception) {
            runCatching { fresh.close() }
            throw e
        }
    }

    fun isOriginal(uri: Uri): Boolean = documentUri == uri

    val stored: Boolean get() = storedFile != null
    private var previewLink: File? = null

    // FileProvider serves the cache directory. Only expose a read-only link for the external viewer.
    @Synchronized
    private fun previewFile(context: Context): File {
        val source = storedFile ?: return checkNotNull(temporaryCopy)
        previewLink?.let { return it }
        val link = File(context.cacheDir, UUID.randomUUID().toString())
        Os.link(source.absolutePath, link.absolutePath)
        previewLink = link
        return link
    }

    fun previewUri(context: Context): Uri {
        val uri = documentUri ?: FileProvider.getUriForFile(
            context, "${context.packageName}.fileprovider", previewFile(context), name,
        )
        require(uri.scheme == ContentResolver.SCHEME_CONTENT) { "Invalid selected document URI" }
        return uri
    }

    override fun close() {
        runCatching { pinned.close() }
        temporaryCopy?.delete()
        previewLink?.delete()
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
            val opener: () -> ParcelFileDescriptor = {
                resolver.openFileDescriptor(uri, "r")
                    ?: throw IOException("The selected file is unavailable")
            }
            val pinned = opener()
            return try {
                val stat = Os.fstat(pinned.fileDescriptor)
                if (!OsConstants.S_ISREG(stat.st_mode) ||
                    (stat.st_size == 0L && reportedSize(resolver, uri) != 0L)
                ) {
                    pinned.close()
                    return copyToCache(resolver, uri, directory, name, type)
                }
                GuestSelectedFile(
                    fileId = UUID.randomUUID(),
                    name = name,
                    size = stat.st_size,
                    type = type,
                    pinned = pinned,
                    initialStat = stat,
                    openSource = opener,
                    temporaryCopy = null,
                    documentUri = uri,
                )
            } catch (e: Exception) {
                runCatching { pinned.close() }
                throw e
            }
        }

        fun stored(file: File): GuestSelectedFile {
            val descriptor = openCached(file)
            try {
                val stat = Os.fstat(descriptor.fileDescriptor)
                return GuestSelectedFile(UUID.randomUUID(), file.name, stat.st_size, mimeFromName(file.name),
                    descriptor, stat, { openCached(file) }, temporaryCopy = null, storedFile = file)
            } catch (error: Exception) {
                descriptor.close()
                throw error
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
            val opener: () -> ParcelFileDescriptor = {
                ParcelFileDescriptor.open(target, ParcelFileDescriptor.MODE_READ_ONLY)
            }
            return try {
                resolver.openInputStream(uri)?.use { input ->
                    target.outputStream().use { output -> input.copyTo(output) }
                } ?: throw IOException("Could not read a selected item")
                val pinned = opener()
                try {
                    val stat = Os.fstat(pinned.fileDescriptor)
                    GuestSelectedFile(
                        fileId = UUID.randomUUID(),
                        name = name,
                        size = stat.st_size,
                        type = type,
                        pinned = pinned,
                        initialStat = stat,
                        openSource = opener,
                        temporaryCopy = target,
                    )
                } catch (e: Exception) {
                    runCatching { pinned.close() }
                    throw e
                }
            } catch (e: Exception) {
                target.delete()
                throw e
            }
        }

        fun checkUnchanged(fd: FileDescriptor, expected: StructStat) {
            val current = Os.fstat(fd)
            check(current.st_size == expected.st_size &&
                current.st_mtim.tv_sec == expected.st_mtim.tv_sec &&
                current.st_mtim.tv_nsec == expected.st_mtim.tv_nsec) {
                "The selected file changed. Select it again"
            }
        }

        @Throws(IOException::class)
        fun readAt(fd: FileDescriptor, offset: Long, size: Long, count: Int): ByteArray {
            require(offset in 0..size) { "Invalid selected file read offset" }
            require(count >= 0) { "Invalid selected file read count" }
            val wanted = minOf(count.toLong(), size - offset).toInt()
            if (wanted == 0) return ByteArray(0)
            val buffer = ByteArray(wanted)
            readInto(fd, buffer, 0, offset, size, count)
            return buffer
        }

        /** Positioned read into an existing buffer, with EINTR retry. */
        @Throws(IOException::class)
        fun readInto(
            fd: FileDescriptor,
            target: ByteArray,
            targetOffset: Int,
            offset: Long,
            size: Long,
            count: Int,
        ): Int {
            val wanted = minOf(count.toLong(), size - offset).toInt()
            var total = 0
            while (total < wanted) {
                val received = try {
                    Os.pread(fd, target, targetOffset + total, wanted - total, offset + total)
                } catch (e: ErrnoException) {
                    if (e.errno == OsConstants.EINTR) continue
                    throw e
                }
                if (received <= 0) break
                total += received
            }
            check(total == wanted) { "The selected file changed during the read" }
            return total
        }

        /**
         * Seekable InputStream backed by pread so BitmapFactory can probe
         * bounds and downsample without loading the whole file into memory.
         */
        fun stream(fd: FileDescriptor, size: Long): InputStream = object : InputStream() {
            private var position = 0L
            private var markPosition = 0L
            private val single = ByteArray(1)

            override fun read(): Int {
                val count = read(single, 0, 1)
                return if (count < 0) -1 else single[0].toInt() and 0xFF
            }

            override fun read(b: ByteArray, off: Int, len: Int): Int {
                if (len == 0) return 0
                if (position >= size) return -1
                val count = minOf(len.toLong(), size - position).toInt()
                val read = readInto(fd, b, off, position, size, count)
                position += read
                return read
            }

            override fun skip(n: Long): Long {
                if (n <= 0L) return 0L
                val target = minOf(size, position + n)
                val skipped = target - position
                position = target
                return skipped
            }

            override fun mark(readlimit: Int) {
                markPosition = position
            }

            override fun reset() {
                position = markPosition
            }

            override fun markSupported(): Boolean = true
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
