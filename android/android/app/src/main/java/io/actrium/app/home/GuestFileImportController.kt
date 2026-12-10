package io.actrium.app.home

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Base64
import android.webkit.MimeTypeMap
import android.widget.ImageView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import io.actrium.app.renderer.KeelCapabilityRequest
import io.actrium.app.renderer.KeelCapabilityResult
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.UUID

/** System file/photo picker and tab-owned attachment cache for Keel file-import. */
class GuestFileImportController(
    private val activity: AppCompatActivity,
) : KeelCapabilityBroker.FileImporter {
    private data class Pending(
        val request: KeelCapabilityRequest,
        val cache: Boolean,
        val reference: Boolean,
        val multiple: Boolean,
        val source: String,
        val completion: (KeelCapabilityResult) -> Unit,
    )

    private data class CachedFile(
        val tabId: String,
        val file: File,
        val name: String,
        val canPreview: Boolean,
    )

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private val cacheRoot by lazy(LazyThreadSafetyMode.NONE) {
        File(activity.cacheDir, "keel-guest-import").apply {
            deleteRecursively()
            mkdirs()
        }
    }
    private val referenceRoot by lazy(LazyThreadSafetyMode.NONE) {
        File(activity.cacheDir, "keel-guest-references").apply {
            deleteRecursively()
            mkdirs()
        }
    }
    private val cachedFiles = mutableMapOf<String, CachedFile>()
    // fileId -> owning tabId -> selected file. References are bounded per tab
    // (mirroring the macOS 64-file cap) and dropped on closeTab / close.
    private val references = mutableMapOf<String, MutableMap<UUID, GuestSelectedFile>>()
    private var pending: Pending? = null
    private var previewDialog: AlertDialog? = null
    private var closed = false

    private val documentsLauncher = activity.registerForActivityResult(
        ActivityResultContracts.OpenMultipleDocuments(),
        ::onSelected,
    )
    private val documentLauncher = activity.registerForActivityResult(
        ActivityResultContracts.OpenDocument(),
    ) { uri -> onSelected(listOfNotNull(uri)) }
    private val photosLauncher = activity.registerForActivityResult(
        ActivityResultContracts.PickMultipleVisualMedia(MAX_FILES),
        ::onSelected,
    )
    private val photoLauncher = activity.registerForActivityResult(
        ActivityResultContracts.PickVisualMedia(),
    ) { uri -> onSelected(listOfNotNull(uri)) }

    override fun pick(
        request: KeelCapabilityRequest,
        input: JSONObject,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        activity.runOnUiThread {
            if (closed) {
                completion(KeelCapabilityResult.failure("The browser closed"))
                return@runOnUiThread
            }
            if (pending != null) {
                completion(KeelCapabilityResult.failure("A file selection is already in progress"))
                return@runOnUiThread
            }
            try {
                val source = input.optString("source", "files")
                val multiple = input.optBoolean("multiple", false)
                val cache = input.optBoolean("cache", false)
                val reference = input.optBoolean("reference", false)
                require(!(cache && reference)) { "Select one file representation" }
                val accept = input.optJSONArray("accept")?.let { values ->
                    (0 until values.length()).map { values.getString(it) }
                } ?: emptyList()
                pending = Pending(request, cache, reference, multiple, source, completion)
                if (source == "photos") {
                    val selection = androidx.activity.result.PickVisualMediaRequest(
                        ActivityResultContracts.PickVisualMedia.ImageOnly,
                    )
                    if (multiple) photosLauncher.launch(selection) else photoLauncher.launch(selection)
                } else {
                    require(source == "files") { "The file picker source is invalid" }
                    val mimeTypes = mimeTypes(accept)
                    if (multiple) documentsLauncher.launch(mimeTypes) else documentLauncher.launch(mimeTypes)
                }
            } catch (e: Exception) {
                pending = null
                completion(KeelCapabilityResult.failure(e.message ?: "Could not open the file picker"))
            }
        }
    }

    override fun openPreview(
        request: KeelCapabilityRequest,
        fileId: String,
        reference: Boolean,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        if (reference) {
            scope.launch {
                try {
                    val id = UUID.fromString(fileId)
                    val loaded = withContext(Dispatchers.IO) {
                        val file = ownedReference(request, id)
                        if (file.size > MAX_PREVIEW_BYTES) null
                        else BitmapFactory.decodeByteArray(file.read(0, file.size.toInt()), 0, file.size.toInt())
                            ?.let { file.name to it }
                    } ?: error("The attachment preview is unavailable")
                    val (name, bitmap) = loaded
                    activity.runOnUiThread { showPreview(name, bitmap, completion) }
                } catch (e: Exception) {
                    completion(KeelCapabilityResult.failure(e.message ?: "Could not preview the attachment"))
                }
            }
            return
        }
        activity.runOnUiThread {
            try {
                val cached = ownedFile(request, fileId)
                require(cached.canPreview) { "The attachment cannot be previewed" }
                val bitmap = BitmapFactory.decodeFile(cached.file.path)
                    ?: error("The attachment preview is unavailable")
                showPreview(cached.name, bitmap, completion)
            } catch (e: Exception) {
                completion(KeelCapabilityResult.failure(e.message ?: "Could not preview the attachment"))
            }
        }
    }

    private fun showPreview(name: String, bitmap: Bitmap, completion: (KeelCapabilityResult) -> Unit) {
        previewDialog?.dismiss()
        val image = ImageView(activity).apply {
            setImageBitmap(bitmap)
            adjustViewBounds = true
            scaleType = ImageView.ScaleType.FIT_CENTER
        }
        previewDialog = AlertDialog.Builder(activity)
            .setTitle(name)
            .setView(image)
            .setPositiveButton("Close", null)
            .show()
        completion(KeelCapabilityResult.success())
    }

    override fun release(
        request: KeelCapabilityRequest,
        fileId: String,
        reference: Boolean,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        activity.runOnUiThread {
            try {
                if (reference) {
                    val id = runCatching { UUID.fromString(fileId) }.getOrNull()
                        ?: return@runOnUiThread completion(KeelCapabilityResult.success())
                    val owned = references[request.tabId]?.remove(id)
                    references[request.tabId]?.takeIf { it.isEmpty() }?.let {
                        references.remove(request.tabId)
                    }
                    owned?.close()
                    return@runOnUiThread completion(KeelCapabilityResult.success())
                }
                // Releasing an already absent file is idempotent (shared
                // contract, macOS acks it too) — only an owned file deletes.
                val cached = cachedFiles[fileId] ?: return@runOnUiThread completion(
                    KeelCapabilityResult.success(),
                )
                cachedFiles.remove(fileId)
                cached.file.delete()
                completion(KeelCapabilityResult.success())
            } catch (e: Exception) {
                completion(KeelCapabilityResult.failure(e.message ?: "Could not release the attachment"))
            }
        }
    }

    override fun read(
        request: KeelCapabilityRequest,
        fileId: String,
        offset: Long,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        scope.launch {
            try {
                val id = UUID.fromString(fileId)
                val data = withContext(Dispatchers.IO) {
                    val file = ownedReference(request, id)
                    file.read(offset, READ_CHUNK_BYTES)
                }
                completion(KeelCapabilityResult.success(
                    JSONObject.quote(Base64.encodeToString(data, Base64.NO_WRAP)),
                ))
            } catch (e: Exception) {
                completion(KeelCapabilityResult.failure(e.message ?: "Could not read the selected file"))
            }
        }
    }

    override fun thumbnail(
        request: KeelCapabilityRequest,
        fileId: String,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        scope.launch {
            try {
                val id = UUID.fromString(fileId)
                val bytes = withContext(Dispatchers.IO) {
                    val file = ownedReference(request, id)
                    buildThumbnail(file)
                }
                val payload = bytes?.let { Base64.encodeToString(it, Base64.NO_WRAP) }
                completion(KeelCapabilityResult.success(
                    if (payload == null) "null" else JSONObject.quote(payload),
                ))
            } catch (e: Exception) {
                completion(KeelCapabilityResult.failure(e.message ?: "Could not build the selected file thumbnail"))
            }
        }
    }

    /** Open a referenced file for the upload pipeline. Caller must close. */
    override fun openUpload(request: KeelCapabilityRequest, fileId: String): KeelCapabilityBroker.FileImporter.UploadSource {
        val id = UUID.fromString(fileId)
        val file = ownedReference(request, id)
        return KeelCapabilityBroker.FileImporter.UploadSource(file.size, file)
    }

    fun closeTab(tabId: String) {
        activity.runOnUiThread {
            pending?.takeIf { it.request.tabId == tabId }?.let {
                pending = null
                it.completion(KeelCapabilityResult.failure("The guest tab closed"))
            }
            val owned = cachedFiles.filterValues { it.tabId == tabId }
            cachedFiles.keys.removeAll(owned.keys)
            owned.values.forEach { it.file.delete() }
            references.remove(tabId)?.values?.forEach { it.close() }
        }
    }

    fun close() {
        closed = true
        pending?.completion?.invoke(KeelCapabilityResult.failure("The browser closed"))
        pending = null
        previewDialog?.dismiss()
        previewDialog = null
        scope.cancel()
        cachedFiles.clear()
        cacheRoot.deleteRecursively()
        references.values.forEach { files -> files.values.forEach { it.close() } }
        references.clear()
        referenceRoot.deleteRecursively()
    }

    private fun onSelected(uris: List<Uri>) {
        val current = pending ?: return
        if (closed) {
            finish(current, KeelCapabilityResult.failure("The browser closed"))
            return
        }
        scope.launch {
            try {
                val fileLimit = if (current.multiple) MAX_FILES else 1
                require(uris.size <= fileLimit) {
                    if (current.multiple) "Select at most 10 attachments at a time"
                    else "Select only one attachment"
                }
                val result = when {
                    current.reference -> registerReferences(current, uris)
                    else -> {
                        var remaining = MAX_TOTAL_BYTES
                        val files = withContext(Dispatchers.IO) {
                            uris.map { uri ->
                                val data = read(uri, remaining)
                                remaining -= data.bytes.size
                                data
                            }
                        }
                        if (current.cache) cache(current.request, files) else inline(files)
                    }
                }
                finish(current, KeelCapabilityResult.success(JSONObject().put("files", result).toString()))
            } catch (e: Exception) {
                finish(current, KeelCapabilityResult.failure(e.message ?: "Could not read the selected items"))
            }
        }
    }

    private fun read(uri: Uri, limit: Int): SelectedFile {
        val name = activity.contentResolver.query(
            uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null,
        )?.use { cursor ->
            if (cursor.moveToFirst()) cursor.getString(0) else null
        }?.takeIf { it.isNotBlank() } ?: "attachment"
        val output = ByteArrayOutputStream()
        activity.contentResolver.openInputStream(uri)?.use { input ->
            val buffer = ByteArray(64 * 1024)
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                require(output.size() + count <= limit) { "Selected attachments exceed the 7 MiB limit" }
                output.write(buffer, 0, count)
            }
        } ?: error("Could not read a selected item")
        val bytes = output.toByteArray()
        val preview = imagePreview(bytes, name)
        return SelectedFile(name, bytes, preview.thumbnail, preview.canPreview)
    }

    private fun inline(files: List<SelectedFile>) = org.json.JSONArray().apply {
        files.forEach { file ->
            put(JSONObject()
                .put("name", file.name)
                .put("base64", Base64.encodeToString(file.bytes, Base64.NO_WRAP))
                .putThumbnail(file.thumbnail))
        }
    }

    private fun cache(request: KeelCapabilityRequest, files: List<SelectedFile>): org.json.JSONArray {
        val directory = File(cacheRoot, UUID.nameUUIDFromBytes(request.tabId.toByteArray()).toString())
        if (!directory.mkdirs() && !directory.isDirectory) error("Could not create the attachment cache")
        val result = org.json.JSONArray()
        try {
            files.forEach { selected ->
                val id = UUID.randomUUID().toString()
                val file = File(directory, id)
                file.writeBytes(selected.bytes)
                cachedFiles[id] = CachedFile(request.tabId, file, selected.name, selected.canPreview)
                result.put(JSONObject()
                    .put("fileId", id)
                    .put("name", selected.name)
                    .put("size", selected.bytes.size)
                    .put("canPreview", selected.canPreview)
                    .putThumbnail(selected.thumbnail))
            }
            return result
        } catch (e: Exception) {
            for (index in 0 until result.length()) {
                val id = result.getJSONObject(index).getString("fileId")
                cachedFiles.remove(id)?.file?.delete()
            }
            throw e
        }
    }

    private fun registerReferences(current: Pending, uris: List<Uri>): org.json.JSONArray {
        val request = current.request
        val perTab = references.getOrPut(request.tabId) { mutableMapOf() }
        val opened = mutableListOf<GuestSelectedFile>()
        try {
            require(perTab.size + uris.size <= MAX_REFERENCES_PER_TAB) {
                "Release some selected files before selecting more"
            }
            val directory = File(
                referenceRoot,
                UUID.nameUUIDFromBytes(request.tabId.toByteArray()).toString(),
            )
            for (uri in uris) {
                val file = if (current.source == "photos") {
                    GuestSelectedFile.copyFromPicker(activity.contentResolver, uri, directory)
                } else {
                    GuestSelectedFile.openDocument(activity.contentResolver, uri)
                }
                perTab[file.fileId] = file
                opened.add(file)
            }
            return org.json.JSONArray().apply {
                opened.forEach { file ->
                    put(JSONObject()
                        .put("fileId", file.fileId.toString())
                        .put("name", file.name)
                        .put("size", file.size)
                        .put("type", file.type))
                }
            }
        } catch (e: Exception) {
            opened.forEach { file ->
                perTab.remove(file.fileId)
                file.close()
            }
            if (perTab.isEmpty()) references.remove(request.tabId)
            throw e
        }
    }

    private fun ownedReference(request: KeelCapabilityRequest, id: UUID): GuestSelectedFile {
        val perTab = references[request.tabId] ?: error("The selected file is unavailable")
        return perTab[id] ?: error("The selected file is unavailable")
    }

    private fun buildThumbnail(file: GuestSelectedFile): ByteArray? {
        if (file.size > MAX_IMAGE_BYTES) return null
        val bytes = file.read(0, file.size.toInt())
        val extension = file.name.substringAfterLast('.', "").lowercase()
        if (extension !in RASTER_EXTENSIONS) return null
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        if (bounds.outWidth !in 1..8192 || bounds.outHeight !in 1..8192) return null
        val options = BitmapFactory.Options().apply {
            inSampleSize = 1
            while (bounds.outWidth / inSampleSize > 256 || bounds.outHeight / inSampleSize > 256) {
                inSampleSize *= 2
            }
        }
        val decoded = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options) ?: return null
        val scale = minOf(128f / decoded.width, 128f / decoded.height, 1f)
        val bitmap = if (scale < 1f) {
            Bitmap.createScaledBitmap(
                decoded,
                (decoded.width * scale).toInt().coerceAtLeast(1),
                (decoded.height * scale).toInt().coerceAtLeast(1),
                true,
            )
        } else decoded
        try {
            for (quality in listOf(70, 42)) {
                val output = ByteArrayOutputStream()
                bitmap.compress(Bitmap.CompressFormat.JPEG, quality, output)
                if (output.size() <= MAX_THUMBNAIL_BYTES) return output.toByteArray()
            }
            return null
        } finally {
            if (bitmap !== decoded) bitmap.recycle()
            decoded.recycle()
        }
    }

    private fun ownedFile(request: KeelCapabilityRequest, fileId: String): CachedFile {
        require(UUID_REGEX.matches(fileId)) { "The attachment file ID is invalid" }
        val cached = cachedFiles[fileId] ?: error("The attachment is unavailable")
        require(cached.tabId == request.tabId && cached.file.isFile) { "The attachment is unavailable" }
        return cached
    }

    private fun mimeTypes(accept: List<String>): Array<String> {
        require(accept.size <= MAX_ACCEPT_FILTERS) { "Too many file type filters" }
        if (accept.isEmpty()) return arrayOf("*/*")
        return accept.map { filter ->
            when {
                filter == "*/*" || filter == "image/*" || filter == "audio/*" || filter == "video/*" -> filter
                filter.startsWith(".") -> MimeTypeMap.getSingleton()
                    .getMimeTypeFromExtension(filter.drop(1).lowercase())
                    ?: error("The requested file type filter is invalid")
                MIME_TYPE.matches(filter) -> filter
                else -> error("The requested file type filter is invalid")
            }
        }.distinct().toTypedArray()
    }

    private fun imagePreview(bytes: ByteArray, name: String): ImagePreview {
        val extension = name.substringAfterLast('.', "").lowercase()
        if (extension !in RASTER_EXTENSIONS) return ImagePreview(false, null)
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        if (bounds.outWidth !in 1..8192 || bounds.outHeight !in 1..8192) {
            return ImagePreview(false, null)
        }
        val options = BitmapFactory.Options().apply {
            inSampleSize = 1
            while (bounds.outWidth / inSampleSize > 256 || bounds.outHeight / inSampleSize > 256) {
                inSampleSize *= 2
            }
        }
        val decoded = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
            ?: return ImagePreview(false, null)
        val scale = minOf(128f / decoded.width, 128f / decoded.height, 1f)
        val bitmap = if (scale < 1f) {
            Bitmap.createScaledBitmap(
                decoded,
                (decoded.width * scale).toInt().coerceAtLeast(1),
                (decoded.height * scale).toInt().coerceAtLeast(1),
                true,
            )
        } else decoded
        try {
            for (quality in listOf(70, 42)) {
                val output = ByteArrayOutputStream()
                bitmap.compress(Bitmap.CompressFormat.JPEG, quality, output)
                if (output.size() <= MAX_THUMBNAIL_BYTES) {
                    return ImagePreview(true, output.toByteArray())
                }
            }
            return ImagePreview(true, null)
        } finally {
            if (bitmap !== decoded) bitmap.recycle()
            decoded.recycle()
        }
    }

    private fun finish(current: Pending, result: KeelCapabilityResult) {
        activity.runOnUiThread {
            if (pending !== current) return@runOnUiThread
            pending = null
            current.completion(result)
        }
    }

    private data class SelectedFile(
        val name: String,
        val bytes: ByteArray,
        val thumbnail: ByteArray?,
        val canPreview: Boolean,
    )

    private data class ImagePreview(
        val canPreview: Boolean,
        val thumbnail: ByteArray?,
    )

    companion object {
        private const val MAX_FILES = 10
        private const val MAX_TOTAL_BYTES = 7 * 1024 * 1024
        private const val MAX_THUMBNAIL_BYTES = 12 * 1024
        private const val MAX_ACCEPT_FILTERS = 32
        private const val MAX_REFERENCES_PER_TAB = 64
        private const val MAX_IMAGE_BYTES = 32 * 1024 * 1024
        private const val MAX_PREVIEW_BYTES = 2 * 1024 * 1024
        private const val READ_CHUNK_BYTES = 256 * 1024
        private val MIME_TYPE = Regex("[A-Za-z0-9!#$&^_.+-]+/[A-Za-z0-9!#$&^_.+*-]+")
        private val UUID_REGEX = Regex("[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}")
        private val RASTER_EXTENSIONS = setOf("png", "jpg", "jpeg", "jpe", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif")
    }
}

private fun JSONObject.putThumbnail(thumbnail: ByteArray?): JSONObject = apply {
    if (thumbnail != null) put("thumbnailBase64", Base64.encodeToString(thumbnail, Base64.NO_WRAP))
}
