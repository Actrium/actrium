package io.actrium.app.home

import android.content.ContentResolver
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.system.Os
import android.system.OsConstants
import android.system.StructStat
import android.webkit.MimeTypeMap
import java.io.Closeable
import java.io.File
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
 * SAF document Uris are pinned with a persistable read permission and an open
 * ParcelFileDescriptor. Photo-picker Uris cannot be persisted, so the bytes
 * are copied into a private cache file up front; that file is then held open
 * like any other reference.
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
        require(offset in 0..size) { "Invalid selected file read offset" }
        require(count >= 0) { "Invalid selected file read count" }
        checkUnchanged()
        val wanted = minOf(count.toLong(), size - offset).toInt()
        if (wanted == 0) return ByteArray(0)
        val buffer = ByteArray(wanted)
        var total = 0
        while (total < wanted) {
            val received = try {
                Os.pread(
                    descriptor.fileDescriptor,
                    buffer,
                    total,
                    wanted - total,
                    offset + total,
                )
            } catch (e: android.system.ErrnoException) {
                if (e.errno == OsConstants.EINTR) continue
                throw e
            }
            if (received <= 0) break
            total += received
        }
        check(total == wanted) { "The selected file changed during the read" }
        checkUnchanged()
        return buffer
    }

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
         * Open a SAF document Uri as a reference. Takes the persistable read
         * permission offered by ACTION_OPEN_DOCUMENT, then opens an fd whose
         * stat snapshot backs the change detection.
         */
        fun openDocument(resolver: ContentResolver, uri: Uri): GuestSelectedFile {
            runCatching {
                resolver.takePersistableUriPermission(
                    uri,
                    android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION,
                )
            }
            val name = displayName(resolver, uri)
            val type = resolver.getType(uri) ?: mimeFromName(name)
            val descriptor = resolver.openFileDescriptor(uri, "r")
                ?: throw IOException("The selected file is unavailable")
            return try {
                val stat = Os.fstat(descriptor.fileDescriptor)
                GuestSelectedFile(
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

        /**
         * Materialize a photo-picker Uri into a private cache file. The picker
         * revokes its transient grant once the owning activity goes away, so
         * holding the original descriptor would be unsafe across reloads.
         */
        fun copyFromPicker(
            resolver: ContentResolver,
            uri: Uri,
            directory: File,
        ): GuestSelectedFile {
            val name = displayName(resolver, uri)
            val type = resolver.getType(uri) ?: mimeFromName(name)
            if (!directory.isDirectory && !directory.mkdirs()) {
                throw IOException("Could not create the attachment cache")
            }
            val target = File(directory, UUID.randomUUID().toString())
            resolver.openInputStream(uri)?.use { input ->
                target.outputStream().use { output -> input.copyTo(output) }
            } ?: throw IOException("Could not read a selected item")
            val descriptor = ParcelFileDescriptor.open(target, ParcelFileDescriptor.MODE_READ_ONLY)
            return try {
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
                target.delete()
                throw e
            }
        }

        private fun displayName(resolver: ContentResolver, uri: Uri): String {
            val name = resolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) cursor.getString(0) else null
            }?.takeIf { it.isNotBlank() }
            return name ?: "attachment"
        }

        private fun mimeFromName(name: String): String {
            val extension = name.substringAfterLast('.', "").lowercase()
            if (extension.isEmpty()) return MIME_FALLBACK
            return MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) ?: MIME_FALLBACK
        }
    }
}
