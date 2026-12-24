package io.actrium.app.home

import android.content.ActivityNotFoundException
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.ParcelFileDescriptor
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
import java.io.IOException
import java.io.File
import java.util.UUID

/** System file/photo picker and tab-owned attachment cache for Keel file-import. */
class GuestFileImportController(
    private val activity: AppCompatActivity,
    private val videoAnchor: () -> android.view.View,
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
        val thumbnail: ByteArray?,
        val canPreview: Boolean,
    )

    private val videos = mutableMapOf<String, GuestVideoPreview>()
    private val pdfPreviews = mutableMapOf<String, GuestPdfPreview>()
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

    // Guards cachedFiles and references. Never perform disk IO inside this lock;
    // readers open an independent descriptor and do their reads outside it.
    private val registryLock = Any()
    private val cachedFiles = mutableMapOf<String, CachedFile>()
    private val references = mutableMapOf<String, MutableMap<UUID, GuestSelectedFile>>()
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
                    openSource(request, id).use { source -> source.read(offset, READ_CHUNK_BYTES) }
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
                    val cachedThumbnail = synchronized(registryLock) {
                        cachedFiles[fileId.toString()]?.takeIf { it.tabId == request.tabId }?.thumbnail
                    }
                    cachedThumbnail ?: openSource(request, id).use { source -> buildThumbnail(source) }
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

    override fun openPreview(
        request: KeelCapabilityRequest,
        fileId: String,
        reference: Boolean,
        external: Boolean,
        page: String?,
        placement: JSONObject?,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        scope.launch {
            try {
                if (!reference) {
                    require(ownedCachedFile(request, fileId).canPreview) { "The attachment cannot be previewed" }
                }
                val id = UUID.fromString(fileId)
                if (placement != null) {
                    require(reference && !external && page == null)
                    placeVideo(request, id, VideoPlacement.parse(placement))
                    completion(KeelCapabilityResult.success())
                    return@launch
                }
                if (page != null) {
                    require(reference && !external)
                    completion(KeelCapabilityResult.success(pdfPage(request, id, page)))
                    return@launch
                }
                val payload = withContext(Dispatchers.IO) {
                    openSource(request, id).use { source -> previewPayload(source, reference && !external) }
                }
                if (payload == null) {
                    require(reference) { "The attachment preview is unavailable" }
                    openDocument(request, id)
                    completion(KeelCapabilityResult.success())
                } else {
                    if (reference) requireCurrentReference(request, id)
                    completion(KeelCapabilityResult.success(payload))
                }
            } catch (e: ActivityNotFoundException) {
                completion(KeelCapabilityResult.failure("No application can open this document"))
            } catch (e: Exception) {
                completion(KeelCapabilityResult.failure(e.message ?: "Could not preview the attachment"))
            }
        }
    }

    private fun previewPayload(source: KeelCapabilityBroker.FileImporter.UploadSource, allowText: Boolean): String? {
        if (!allowText || !isTextPreview(source.name)) return buildPreviewDataUri(source)?.let { JSONObject.quote(it) }
        val text = if (source.size <= 64 * 1024) {
            String(source.read(0, source.size.toInt()), Charsets.UTF_8)
        } else JSONObject.NULL
        return JSONObject().put("name", source.name).put("text", text).toString()
    }

    internal fun checkExportDestination(request: KeelCapabilityRequest, fileId: String, uri: Uri) {
        val source = requireCurrentReference(request, UUID.fromString(fileId))
        require(!source.isOriginal(uri)) { "Choose a different destination from the original file" }
    }

    internal fun exportName(request: KeelCapabilityRequest, fileId: String): String =
        requireCurrentReference(request, UUID.fromString(fileId)).name

    private fun requireCurrentReference(request: KeelCapabilityRequest, id: UUID): GuestSelectedFile =
        synchronized(registryLock) {
            check(!closed) { "The browser closed" }
            references[request.tabId]?.get(id) ?: error("The attachment is unavailable")
        }

    private suspend fun placeVideo(request: KeelCapabilityRequest, id: UUID, placement: VideoPlacement) {
        val tab = request.tabId
        val current = videos[tab]
        if (placement.top == null) {
            if (current != null && placement.closes(id, current.fileId, current.session)) {
                videos.remove(tab)?.close()
            }
            return
        }
        val file = requireCurrentReference(request, id)
        require(isVideoPreview(file.name) && GuestTabStore.activeTabId == tab) { "Invalid video preview" }
        videos.remove(tab)?.close()
        val viewer = GuestVideoPreview(activity, videoAnchor(), id, placement.session, placement.top)
        videos[tab] = viewer
        var descriptor: ParcelFileDescriptor? = null
        try {
            withContext(Dispatchers.IO) { descriptor = file.openBorrowed() }
            check(videos[tab] === viewer && requireCurrentReference(request, id) === file && GuestTabStore.activeTabId == tab)
            viewer.start(checkNotNull(descriptor), file.size)
            descriptor = null
        } catch (error: Exception) {
            if (videos[tab] === viewer) videos.remove(tab)?.close()
            throw error
        } finally {
            descriptor?.close()
        }
    }

    fun showVideosFor(tab: String?) {
        videos.forEach { (id, video) -> video.setVisible(id == tab) }
    }

    private suspend fun pdfPage(request: KeelCapabilityRequest, id: UUID, page: String): String {
        val tab = request.tabId
        val current = pdfPreviews[tab]
        if (page == "close") {
            if (current?.fileId == id) pdfPreviews.remove(tab)?.close()
            return "null"
        }
        val file = requireCurrentReference(request, id)
        require(file.name.endsWith(".pdf", ignoreCase = true) && GuestTabStore.activeTabId == tab) {
            "PDF preview requires an active tab and a PDF attachment"
        }
        val reader = if (current != null && current.fileId == id) current else {
            current?.close()
            GuestPdfPreview(activity, file).also { pdfPreviews[tab] = it }
        }
        try {
            val result = reader.page(page.toInt())
            check(pdfPreviews[tab] === reader && requireCurrentReference(request, id) === file)
            return result
        } catch (error: Exception) {
            if (pdfPreviews[tab] === reader) pdfPreviews.remove(tab)?.close()
            throw error
        }
    }

    private fun openDocument(request: KeelCapabilityRequest, id: UUID) {
        val file = requireCurrentReference(request, id)
        // The embedded Guest surface owns input focus, so the host Activity
        // reports hasWindowFocus() == false even while its tab is on screen
        // (and after the file picker overlay closes). Require only that the
        // requesting tab is the active one before launching an external viewer.
        check(GuestTabStore.activeTabId == request.tabId) {
            "The preview requires an active tab"
        }
        val type = previewMime(file.name, file.type)
            ?: error("This file type is not supported for preview")
        val intent = Intent(Intent.ACTION_VIEW)
            .setDataAndType(file.previewUri(activity), type)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        activity.startActivity(intent)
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
                    val owned = synchronized(registryLock) {
                        references[request.tabId]?.remove(id)?.also {
                            if (references[request.tabId]?.isEmpty() == true) references.remove(request.tabId)
                        }
                    }
                    if (videos[request.tabId]?.fileId == id) videos.remove(request.tabId)?.close()
                    if (pdfPreviews[request.tabId]?.fileId == id) pdfPreviews.remove(request.tabId)?.close()
                    owned?.close()
                    return@runOnUiThread completion(KeelCapabilityResult.success())
                }
                // Releasing an already absent file is idempotent (shared
                // contract, macOS acks it too) — only an owned file deletes.
                val cached = synchronized(registryLock) { cachedFiles.remove(fileId) }
                    ?: return@runOnUiThread completion(KeelCapabilityResult.success())
                cached.file.delete()
                completion(KeelCapabilityResult.success())
            } catch (e: Exception) {
                completion(KeelCapabilityResult.failure(e.message ?: "Could not release the attachment"))
            }
        }
    }

    override fun openUpload(request: KeelCapabilityRequest, fileId: String): KeelCapabilityBroker.FileImporter.UploadSource {
        return openSource(request, UUID.fromString(fileId))
    }

    /** Borrow a seekable descriptor for a referenced or cached attachment. */
    private fun openSource(request: KeelCapabilityRequest, id: UUID): KeelCapabilityBroker.FileImporter.UploadSource {
        val fileId = id.toString()
        val reference = synchronized(registryLock) {
            check(!closed) { "The browser closed" }
            references[request.tabId]?.get(id)
        }
        if (reference != null) {
            // openBorrowed opens a fresh fd, so release() cannot close it mid-read.
            return KeelCapabilityBroker.FileImporter.UploadSource(
                reference.size,
                reference.name,
                reference.openBorrowed(),
                reference.initialStat,
            )
        }
        val borrowed: Pair<String, Pair<Long, ParcelFileDescriptor>> = synchronized(registryLock) {
            check(!closed) { "The browser closed" }
            val cached = cachedFiles[fileId]
            require(cached != null && cached.tabId == request.tabId && cached.file.isFile) {
                "The attachment is unavailable"
            }
            cached.name to (cached.file.length() to GuestSelectedFile.openCached(cached.file))
        }
        return KeelCapabilityBroker.FileImporter.UploadSource(
            borrowed.second.first,
            borrowed.first,
            borrowed.second.second,
        )
    }

    fun closeTab(tabId: String) {
        activity.runOnUiThread {
            videos.remove(tabId)?.close()
            pdfPreviews.remove(tabId)?.close()
            pending?.takeIf { it.request.tabId == tabId }?.let {
                pending = null
                it.completion(KeelCapabilityResult.failure("The guest tab closed"))
            }
            val retiredCached: List<File>
            val retiredRefs: List<GuestSelectedFile>
            synchronized(registryLock) {
                val owned = cachedFiles.filterValues { it.tabId == tabId }
                cachedFiles.keys.removeAll(owned.keys)
                retiredCached = owned.values.map { it.file }
                retiredRefs = references.remove(tabId)?.values?.toList().orEmpty()
            }
            retiredCached.forEach { it.delete() }
            retiredRefs.forEach { it.close() }
        }
    }

    fun close() {
        videos.values.forEach { it.close() }
        videos.clear()
        pdfPreviews.values.forEach { it.close() }
        pdfPreviews.clear()
        val currentPending: Pending?
        val retiredCached: List<File>
        val retiredRefs: List<GuestSelectedFile>
        synchronized(registryLock) {
            closed = true
            currentPending = pending
            pending = null
            retiredCached = cachedFiles.values.map { it.file }
            retiredRefs = references.values.flatMap { it.values }
            cachedFiles.clear()
            references.clear()
        }
        currentPending?.completion?.invoke(KeelCapabilityResult.failure("The browser closed"))
        scope.cancel()
        retiredCached.forEach { it.delete() }
        retiredRefs.forEach { it.close() }
        cacheRoot.deleteRecursively()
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
                val result = withContext(Dispatchers.IO) {
                    when {
                        current.reference -> registerReferences(current, uris)
                        else -> {
                            var remaining = MAX_TOTAL_BYTES
                            val files = uris.map { uri ->
                                val data = read(uri, remaining)
                                remaining -= data.bytes.size
                                data
                            }
                            if (current.cache) cache(current.request, files) else inline(files)
                        }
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
                synchronized(registryLock) {
                    check(!closed) { "The browser closed" }
                    cachedFiles[id] = CachedFile(
                        request.tabId,
                        file,
                        selected.name,
                        selected.thumbnail,
                        selected.canPreview,
                    )
                }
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
                synchronized(registryLock) { cachedFiles.remove(id) }?.file?.delete()
            }
            throw e
        }
    }

    internal fun registerStored(request: KeelCapabilityRequest, path: File, name: String, type: String): String {
        val file = try {
            GuestSelectedFile.stored(path, name, type)
        } catch (error: Exception) {
            if (!path.delete()) throw IOException("Failed to remove staged preview", error)
            throw error
        }
        try {
            synchronized(registryLock) {
                check(!closed) { "The browser closed" }
                val active = references.getOrPut(request.tabId) { mutableMapOf() }
                check(active.size < MAX_REFERENCES_PER_TAB) { "Too many active file previews" }
                active[file.fileId] = file
            }
            return file.fileId.toString()
        } catch (error: Exception) {
            file.close()
            throw error
        }
    }

    private fun registerReferences(current: Pending, uris: List<Uri>): org.json.JSONArray {
        val request = current.request
        synchronized(registryLock) {
            check(!closed) { "The browser closed" }
            val existing = references[request.tabId]?.size ?: 0
            require(existing + uris.size <= MAX_REFERENCES_PER_TAB) {
                "Release some selected files before selecting more"
            }
        }
        val directory = File(
            referenceRoot,
            UUID.nameUUIDFromBytes(request.tabId.toByteArray()).toString(),
        )
        val opened = mutableListOf<GuestSelectedFile>()
        try {
            for (uri in uris) {
                val file = if (current.source == "photos") {
                    GuestSelectedFile.copyToCache(activity.contentResolver, uri, directory)
                } else {
                    GuestSelectedFile.openDocument(activity.contentResolver, uri, directory)
                }
                opened.add(file)
                synchronized(registryLock) {
                    check(!closed) { "The browser closed" }
                    references.getOrPut(request.tabId) { mutableMapOf() }[file.fileId] = file
                }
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
            synchronized(registryLock) {
                val perTab = references[request.tabId]
                opened.forEach { file -> perTab?.remove(file.fileId) }
                if (perTab?.isEmpty() == true) references.remove(request.tabId)
            }
            opened.forEach { it.close() }
            throw e
        }
    }

    private fun buildThumbnail(source: KeelCapabilityBroker.FileImporter.UploadSource): ByteArray? {
        if (source.size > MAX_IMAGE_BYTES || source.size > Int.MAX_VALUE) return null
        val extension = source.name.substringAfterLast('.', "").lowercase()
        if (extension !in RASTER_EXTENSIONS) return null
        val bounds = readBounds(source) ?: return null
        val options = sampleOptions(bounds, 128)
        val decoded = source.openStream().use { BitmapFactory.decodeStream(it, null, options) } ?: return null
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

    private fun buildPreviewDataUri(source: KeelCapabilityBroker.FileImporter.UploadSource): String? {
        if (source.size > MAX_IMAGE_BYTES || source.size > Int.MAX_VALUE) return null
        val extension = source.name.substringAfterLast('.', "").lowercase()
        if (extension !in RASTER_EXTENSIONS) return null
        val bounds = readBounds(source) ?: return null
        for (maxDimension in PREVIEW_DIMENSIONS) {
            val options = sampleOptions(bounds, maxDimension)
            val bitmap = source.openStream().use { BitmapFactory.decodeStream(it, null, options) } ?: return null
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
        }
        return null
    }

    private fun readBounds(source: KeelCapabilityBroker.FileImporter.UploadSource): BitmapFactory.Options? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        source.openStream().use { BitmapFactory.decodeStream(it, null, bounds) }
        if (bounds.outWidth !in 1..MAX_IMAGE_DIMENSION || bounds.outHeight !in 1..MAX_IMAGE_DIMENSION) {
            return null
        }
        return bounds
    }

    private fun sampleOptions(bounds: BitmapFactory.Options, maxDimension: Int): BitmapFactory.Options {
        return BitmapFactory.Options().apply {
            inSampleSize = 1
            while (bounds.outWidth / inSampleSize > maxDimension || bounds.outHeight / inSampleSize > maxDimension) {
                inSampleSize *= 2
            }
        }
    }

    private fun ownedCachedFile(request: KeelCapabilityRequest, fileId: String): CachedFile {
        require(UUID_REGEX.matches(fileId)) { "The attachment file ID is invalid" }
        return synchronized(registryLock) {
            val cached = cachedFiles[fileId] ?: error("The attachment is unavailable")
            require(cached.tabId == request.tabId && cached.file.isFile) { "The attachment is unavailable" }
            cached
        }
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
        val options = sampleOptions(bounds, 256)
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
        private const val READ_CHUNK_BYTES = 256 * 1024
        private const val MAX_THUMBNAIL_BYTES = 12 * 1024
        private const val MAX_PREVIEW_BYTES = 2 * 1024 * 1024
        private const val MAX_IMAGE_DIMENSION = 8192
        private const val MAX_ACCEPT_FILTERS = 32
        private const val MAX_REFERENCES_PER_TAB = 64
        private const val MAX_IMAGE_BYTES = 32 * 1024 * 1024
        private val PREVIEW_DIMENSIONS = listOf(2048, 1024, 512)
        private val MIME_TYPE = Regex("[A-Za-z0-9!#$&^_.+-]+/[A-Za-z0-9!#$&^_.+*-]+")
        private val UUID_REGEX = Regex("[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}")
        private val RASTER_EXTENSIONS = setOf("png", "jpg", "jpeg", "jpe", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif")
    }
}

private fun JSONObject.putThumbnail(thumbnail: ByteArray?): JSONObject = apply {
    if (thumbnail != null) put("thumbnailBase64", Base64.encodeToString(thumbnail, Base64.NO_WRAP))
}

// Derive the outgoing Intent type from the allowed extension, never from provider metadata.
private val previewTypes = mapOf(
    "doc" to "application/msword",
    "xls" to "application/vnd.ms-excel",
    "ppt" to "application/vnd.ms-powerpoint",
    "docx" to "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "xlsx" to "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "pptx" to "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "pdf" to "application/pdf",
    "txt" to "text/plain",
    "md" to "text/markdown",
    "markdown" to "text/markdown",
    "json" to "application/json",
    "csv" to "text/csv",
    "tsv" to "text/tab-separated-values",
    "rtf" to "application/rtf",
    "odt" to "application/vnd.oasis.opendocument.text",
    "ods" to "application/vnd.oasis.opendocument.spreadsheet",
    "odp" to "application/vnd.oasis.opendocument.presentation",
    "pages" to "application/vnd.apple.pages",
    "numbers" to "application/vnd.apple.numbers",
    "key" to "application/vnd.apple.keynote",
    "epub" to "application/epub+zip",
    "mp4" to "video/mp4",
    "mov" to "video/quicktime",
    "m4v" to "video/x-m4v",
    "webm" to "video/webm",
    "mkv" to "video/x-matroska",
    "avi" to "video/x-msvideo",
    "mpeg" to "video/mpeg",
    "mpg" to "video/mpeg",
    "3gp" to "video/3gpp",
    "mp3" to "audio/mpeg",
    "m4a" to "audio/mp4",
    "aac" to "audio/aac",
    "wav" to "audio/wav",
    "flac" to "audio/flac",
    "ogg" to "audio/ogg",
    "opus" to "audio/opus",
    "aif" to "audio/aiff",
    "aiff" to "audio/aiff",
    "zip" to "application/zip",
    "7z" to "application/x-7z-compressed",
    "rar" to "application/vnd.rar",
    "tar" to "application/x-tar",
    "gz" to "application/gzip",
    "tgz" to "application/gzip",
    "bz2" to "application/x-bzip2",
    "xz" to "application/x-xz",
)

internal fun isVideoPreview(name: String): Boolean =
    previewTypes[name.substringAfterLast('.', "").lowercase()]?.startsWith("video/") == true

internal fun isTextPreview(name: String): Boolean =
    when (name.substringAfterLast('.', "").lowercase()) {
        "txt", "md", "markdown", "json" -> true
        else -> false
    }

internal fun previewMime(name: String, reported: String): String? {
    if (reported.equals("application/vnd.android.package-archive", ignoreCase = true)) return null
    return previewTypes[name.substringAfterLast('.', "").lowercase()]
}
