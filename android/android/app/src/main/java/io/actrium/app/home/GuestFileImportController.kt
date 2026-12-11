package io.actrium.app.home

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Base64
import android.webkit.MimeTypeMap
import androidx.activity.result.contract.ActivityResultContracts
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
import java.io.RandomAccessFile
import java.util.UUID

/** System file/photo picker and tab-owned attachment cache for Keel file-import. */
class GuestFileImportController(
    private val activity: AppCompatActivity,
) : KeelCapabilityBroker.FileImporter {
    private data class Pending(
        val request: KeelCapabilityRequest,
        val cache: Boolean,
        val multiple: Boolean,
        val completion: (KeelCapabilityResult) -> Unit,
    )

    private data class CachedFile(
        val tabId: String,
        val file: File,
        val name: String,
        val thumbnail: ByteArray?,
        val canPreview: Boolean,
    )

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private val cacheRoot by lazy(LazyThreadSafetyMode.NONE) {
        File(activity.cacheDir, "keel-guest-import").apply {
            deleteRecursively()
            mkdirs()
        }
    }
    private val cachedFiles = mutableMapOf<String, CachedFile>()
    private var pending: Pending? = null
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
                val accept = input.optJSONArray("accept")?.let { values ->
                    (0 until values.length()).map { values.getString(it) }
                } ?: emptyList()
                pending = Pending(request, cache, multiple, completion)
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

    override fun read(
        request: KeelCapabilityRequest,
        fileId: String,
        offset: Long,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        scope.launch {
            try {
                val cached = ownedFile(request, fileId)
                val base64 = withContext(Dispatchers.IO) {
                    RandomAccessFile(cached.file, "r").use { file ->
                        require(offset in 0..file.length()) { "The selected file read offset is invalid" }
                        file.seek(offset)
                        val bytes = ByteArray(minOf(READ_CHUNK_BYTES.toLong(), file.length() - offset).toInt())
                        file.readFully(bytes)
                        Base64.encodeToString(bytes, Base64.NO_WRAP)
                    }
                }
                completion(KeelCapabilityResult.success(JSONObject.quote(base64)))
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
        activity.runOnUiThread {
            try {
                val thumbnail = ownedFile(request, fileId).thumbnail
                val payload = thumbnail?.let {
                    JSONObject.quote(Base64.encodeToString(it, Base64.NO_WRAP))
                } ?: "null"
                completion(KeelCapabilityResult.success(payload))
            } catch (e: Exception) {
                completion(KeelCapabilityResult.failure(e.message ?: "The attachment thumbnail is unavailable"))
            }
        }
    }

    override fun openPreview(
        request: KeelCapabilityRequest,
        fileId: String,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        scope.launch {
            try {
                val cached = ownedFile(request, fileId)
                require(cached.canPreview) { "The attachment cannot be previewed" }
                val dataUri = withContext(Dispatchers.IO) { previewDataUri(cached.file) }
                completion(KeelCapabilityResult.success(JSONObject.quote(dataUri)))
            } catch (e: Exception) {
                completion(KeelCapabilityResult.failure(e.message ?: "Could not preview the attachment"))
            }
        }
    }

    override fun release(
        request: KeelCapabilityRequest,
        fileId: String,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        activity.runOnUiThread {
            try {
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

    fun closeTab(tabId: String) {
        activity.runOnUiThread {
            pending?.takeIf { it.request.tabId == tabId }?.let {
                pending = null
                it.completion(KeelCapabilityResult.failure("The guest tab closed"))
            }
            val owned = cachedFiles.filterValues { it.tabId == tabId }
            cachedFiles.keys.removeAll(owned.keys)
            owned.values.forEach { it.file.delete() }
        }
    }

    fun close() {
        closed = true
        pending?.completion?.invoke(KeelCapabilityResult.failure("The browser closed"))
        pending = null
        scope.cancel()
        cachedFiles.clear()
        cacheRoot.deleteRecursively()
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
                var remaining = MAX_TOTAL_BYTES
                val files = withContext(Dispatchers.IO) {
                    uris.map { uri ->
                        val data = read(uri, remaining)
                        remaining -= data.bytes.size
                        data
                    }
                }
                val result = if (current.cache) cache(current.request, files) else inline(files)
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
                cachedFiles[id] = CachedFile(request.tabId, file, selected.name, selected.thumbnail, selected.canPreview)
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
        if (bounds.outWidth !in 1..MAX_IMAGE_DIMENSION || bounds.outHeight !in 1..MAX_IMAGE_DIMENSION) {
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

    private fun previewDataUri(file: File): String {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        require(bounds.outWidth in 1..MAX_IMAGE_DIMENSION && bounds.outHeight in 1..MAX_IMAGE_DIMENSION) {
            "The attachment cannot be previewed"
        }
        var maxDimension = PREVIEW_MAX_DIMENSION
        while (true) {
            val options = BitmapFactory.Options().apply {
                inSampleSize = 1
                while (bounds.outWidth / inSampleSize > maxDimension ||
                    bounds.outHeight / inSampleSize > maxDimension
                ) {
                    inSampleSize *= 2
                }
            }
            val bitmap = BitmapFactory.decodeFile(file.path, options)
                ?: error("The attachment preview is unavailable")
            try {
                val formats = buildList {
                    if (bitmap.hasAlpha()) add(Bitmap.CompressFormat.PNG to 100)
                    add(Bitmap.CompressFormat.JPEG to 85)
                    add(Bitmap.CompressFormat.JPEG to 42)
                }
                for ((format, quality) in formats) {
                    val output = ByteArrayOutputStream()
                    bitmap.compress(format, quality, output)
                    if (output.size() <= MAX_PREVIEW_BYTES) {
                        val mediaType = if (format == Bitmap.CompressFormat.PNG) "image/png" else "image/jpeg"
                        val base64 = Base64.encodeToString(output.toByteArray(), Base64.NO_WRAP)
                        return "data:$mediaType;base64,$base64"
                    }
                }
            } finally {
                bitmap.recycle()
            }
            if (maxDimension <= MIN_PREVIEW_DIMENSION) break
            maxDimension /= 2
        }
        error("The attachment preview is too large")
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
        private const val READ_CHUNK_BYTES = 256 * 1024
        private const val MAX_THUMBNAIL_BYTES = 12 * 1024
        private const val MAX_PREVIEW_BYTES = 2 * 1024 * 1024
        private const val MAX_IMAGE_DIMENSION = 8192
        private const val PREVIEW_MAX_DIMENSION = 2048
        private const val MIN_PREVIEW_DIMENSION = 512
        private const val MAX_ACCEPT_FILTERS = 32
        private val MIME_TYPE = Regex("[A-Za-z0-9!#$&^_.+-]+/[A-Za-z0-9!#$&^_.+*-]+")
        private val UUID_REGEX = Regex("[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}")
        private val RASTER_EXTENSIONS = setOf("png", "jpg", "jpeg", "jpe", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif")
    }
}

private fun JSONObject.putThumbnail(thumbnail: ByteArray?): JSONObject = apply {
    if (thumbnail != null) put("thumbnailBase64", Base64.encodeToString(thumbnail, Base64.NO_WRAP))
}
