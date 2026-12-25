package io.actrium.app.home

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.util.Base64
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.lifecycle.lifecycleScope
import io.actrium.app.core.log.AppLog
import io.actrium.app.renderer.KeelCapabilityRequest
import io.actrium.app.renderer.KeelCapabilityResult
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File
import java.io.OutputStream
import java.io.RandomAccessFile

internal class GuestFileExporter(
    private val activity: ComponentActivity,
    private val importer: GuestFileImportController,
    private val current: (String, String) -> Boolean,
    private val hasGrant: (KeelCapabilityRequest, String) -> Boolean,
) : KeelCapabilityBroker.FileExporter {
    private class Transfer(val revision: String, val id: Long, val file: RandomAccessFile)
    private class Pending(
        val request: KeelCapabilityRequest,
        val source: RandomAccessFile?,
        val fileId: String?,
        val complete: (KeelCapabilityResult) -> Unit,
    )

    private val transfers = mutableMapOf<String, Transfer>()
    private val writing = mutableSetOf<String>()
    @Volatile private var pending: Pending? = null
    private var picking = false
    private val launcher = activity.registerForActivityResult(ActivityResultContracts.CreateDocument("*/*"), ::destination)
    private val writer = ExportDestinationWriter<Uri>(
        scope = activity.lifecycleScope,
        io = Dispatchers.IO,
        open = { activity.contentResolver.openOutputStream(it, "wt") },
        discard = { uri ->
            val removed = discardExportDocument(activity.applicationContext, uri)
            if (!removed) AppLog.w(TAG) { "the provider did not remove the export destination" }
            removed
        },
    )

    private fun requireAccess(request: KeelCapabilityRequest, reference: Boolean) {
        check(hasGrant(request, "host:file-export.save")) { "File export permission is unavailable" }
        if (reference) check(hasGrant(request, "host:file-import.pick")) { "File access was revoked" }
    }

    override fun save(request: KeelCapabilityRequest, input: JSONObject, completion: (KeelCapabilityResult) -> Unit) {
        activity.lifecycleScope.launch {
            if (!writing.add(request.tabId)) {
                completion(KeelCapabilityResult.failure("An export request is in progress"))
                return@launch
            }
            try {
                check(current(request.tabId, request.frontRevision)) { "The document closed" }
                val action = input.getString("action")
                if (action != "abort") requireAccess(request, action == "reference")
                if (action == "reference") {
                    val id = input.getString("fileId")
                    val name = importer.exportName(request, id)
                    present(name, Pending(request, null, id, completion))
                } else {
                    generated(request, input, action, completion)
                }
            } catch (error: Exception) {
                completion(KeelCapabilityResult.failure(error.message ?: "Could not export file"))
            } finally {
                writing.remove(request.tabId)
            }
        }
    }

    private fun copyReference(item: Pending, id: String, output: RandomAccessFile) {
        importer.openUpload(item.request, id).use { file ->
            var offset = 0L
            while (offset < file.size) {
                check(pending === item) { "The document closed" }
                val bytes = file.read(offset, CHUNK)
                check(bytes.isNotEmpty()) { "Unexpected end of file" }
                output.write(bytes)
                offset += bytes.size
            }
        }
    }

    private suspend fun generated(
        request: KeelCapabilityRequest,
        input: JSONObject,
        action: String,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        val tab = request.tabId
        val id = input.getLong("transfer")
        if (transfers[tab]?.revision != request.frontRevision) transfers.remove(tab)?.file?.close()
        require(id > 0)
        val previous = transfers[tab]
        if (action == "abort") {
            if (previous?.id == id) transfers.remove(tab)?.file?.close()
            completion(result(false))
            return
        }
        require(action == "write" || action == "finish")
        if (previous != null && previous.id != id) {
            require(input.getLong("offset") == 0L) { "Invalid export transfer" }
            transfers.remove(tab)?.file?.close()
        }
        val transfer = transfers.remove(tab) ?: Transfer(request.frontRevision, id, createSpool())
        val file = transfer.file
        try {
            require(file.length() == input.getLong("offset")) { "Invalid export offset" }
            if (action == "write") {
                withContext(Dispatchers.IO) {
                    val bytes = Base64.decode(input.getString("base64"), Base64.NO_WRAP)
                    require(bytes.size in 1..CHUNK)
                    require(file.length() <= MAX_STAGED_BYTES - bytes.size) { "Generated file exceeds 256 MiB" }
                    file.write(bytes)
                }
                check(current(tab, request.frontRevision)) { "The document closed" }
                transfers[tab] = transfer
                completion(result(false))
                return
            }
            present(input.getString("name"), Pending(request, file, null, completion))
        } catch (error: Exception) {
            file.close()
            throw error
        }
    }

    private fun createSpool(): RandomAccessFile {
        val path = File.createTempFile("export", ".tmp", activity.cacheDir)
        val file = RandomAccessFile(path, "rw")
        if (!path.delete()) {
            file.close()
            error("Could not unlink export file")
        }
        return file
    }

    private fun present(name: String, item: Pending) {
        try {
            check(!picking && pending == null) { "Another file export is in progress" }
            require(name.toByteArray().size in 1..255 && name != "." && name != ".." &&
                name.none { it == '/' || it == '\\' || it.isISOControl() })
            pending = item
            picking = true
            AppLog.i(TAG) { "launching the export destination picker (${item.fileId != null})" }
            try {
                launcher.launch(name)
            } catch (error: Exception) {
                pending = null
                picking = false
                throw error
            }
        } catch (error: Exception) {
            item.source?.close()
            throw error
        }
    }

    private fun destination(uri: Uri?) {
        picking = false
        val item = pending
        if (item == null) {
            // The picker result can name a document this export never opened:
            // an existing file chosen for replacement after the activity was
            // recreated. Ownership cannot be established, so leave it alone.
            if (uri != null) {
                AppLog.w(TAG) { "the picker returned without a pending export; leaving the destination untouched" }
            }
            return
        }
        if (uri == null) {
            AppLog.i(TAG) { "export destination cancelled" }
            if (release(item)) item.complete(result(false))
            return
        }
        writer.write(
            target = uri,
            prepare = {
                // Generated bytes were already produced under the grant
                // checked when the request was accepted; the user picking a
                // destination is the consent for this final write. The
                // reference path still re-reads source data, so it stays
                // behind the live grant check.
                if (item.fileId != null) requireAccess(item.request, true)
            },
            copy = { open -> writeDestination(item, uri, open) },
            done = { outcome ->
                val owned = release(item)
                if (outcome.written) {
                    AppLog.i(TAG) { "export destination written (${item.fileId != null})" }
                    if (owned) item.complete(result(true))
                } else {
                    AppLog.w(TAG, outcome.error) { "export destination failed (discarded=${outcome.discarded})" }
                    if (owned) {
                        item.complete(
                            KeelCapabilityResult.failure(outcome.error?.message ?: "Could not write file"),
                        )
                    }
                }
            },
        )
    }

    /** Releases the pending export; false when something else already did. */
    private fun release(item: Pending): Boolean {
        if (pending !== item) return false
        pending = null
        item.source?.close()
        return true
    }

    private fun writeDestination(item: Pending, uri: Uri, open: () -> OutputStream) {
        val guarded = {
            check(pending === item) { "The document closed" }
            open()
        }
        val id = item.fileId
        if (id == null) {
            copySpool(checkNotNull(item.source), guarded)
            return
        }
        importer.checkExportDestination(item.request, id, uri)
        createSpool().use { spool ->
            stageReference(spool, { copyReference(item, id, spool) }, guarded)
        }
    }

    fun closeTab(tab: String) {
        // Only staging state is tab-scoped. A finished export must outlive the
        // guest session that requested it: the system picker is in front of
        // the app by then, and Android may reclaim the renderer process while
        // we wait. Dropping the staged file here would leave the destination
        // document empty.
        transfers.remove(tab)?.file?.close()
        pending?.takeIf { it.request.tabId == tab }?.let {
            AppLog.i(TAG) { "keeping the staged export after its guest session closed" }
        }
    }

    fun close() {
        pending?.let { item ->
            pending = null
            item.source?.close()
            item.complete(KeelCapabilityResult.failure("The document closed"))
        }
        transfers.keys.toList().forEach(::closeTab)
    }

    private fun result(saved: Boolean) = KeelCapabilityResult.success(JSONObject().put("saved", saved).toString())

    private companion object {
        const val MAX_STAGED_BYTES = 256L * 1024 * 1024
    }
}

private const val CHUNK = 256 * 1024
private const val TAG = "GuestFileExporter"

/**
 * Removes a destination document this export truncated. The standard
 * DocumentsProvider rejects [android.content.ContentResolver.delete], so
 * document URIs go through [DocumentsContract.deleteDocument]. Returns false
 * when the provider refused to remove the document.
 */
internal fun discardExportDocument(context: Context, uri: Uri): Boolean {
    val resolver = context.contentResolver
    return runCatching {
        if (DocumentsContract.isDocumentUri(context, uri)) {
            DocumentsContract.deleteDocument(resolver, uri)
        } else {
            resolver.delete(uri, null, null) > 0
        }
    }.onFailure {
        AppLog.w(TAG, it) { "could not discard the export destination" }
    }.getOrDefault(false)
}

// Different provider URIs can alias the same file. Finish reading before opening a truncating stream.
internal fun stageReference(spool: RandomAccessFile, read: () -> Unit, open: () -> OutputStream) {
    read()
    copySpool(spool, open)
}

private fun copySpool(spool: RandomAccessFile, open: () -> OutputStream) {
    spool.seek(0)
    open().use { output ->
        val buffer = ByteArray(CHUNK)
        while (true) {
            val count = spool.read(buffer)
            if (count < 0) break
            output.write(buffer, 0, count)
        }
    }
}
