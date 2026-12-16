package io.actrium.app.home

import android.net.Uri
import android.util.Base64
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.lifecycle.lifecycleScope
import io.actrium.app.renderer.KeelCapabilityRequest
import io.actrium.app.renderer.KeelCapabilityResult
import java.io.Closeable
import java.io.File
import java.io.OutputStream
import java.io.RandomAccessFile
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

internal class GuestFileExporter(
    private val activity: ComponentActivity,
    private val importer: GuestFileImportController,
    private val current: (String, String) -> Boolean,
) : KeelCapabilityBroker.FileExporter {
    private class Transfer(val revision: String, val id: Long, val file: RandomAccessFile)
    private class Pending(
        val tab: String,
        val revision: String,
        val source: Closeable?,
        val copy: (OutputStream) -> Unit,
        val complete: (KeelCapabilityResult) -> Unit,
    )

    private val transfers = mutableMapOf<String, Transfer>()
    private val writing = mutableSetOf<String>()
    @Volatile private var pending: Pending? = null
    private var picking = false
    private val launcher = activity.registerForActivityResult(ActivityResultContracts.CreateDocument("*/*"), ::destination)

    override fun save(request: KeelCapabilityRequest, input: JSONObject, completion: (KeelCapabilityResult) -> Unit) {
        activity.lifecycleScope.launch {
            if (!writing.add(request.tabId)) {
                completion(KeelCapabilityResult.failure("An export request is in progress"))
                return@launch
            }
            try {
                check(current(request.tabId, request.frontRevision)) { "The document closed" }
                val action = input.getString("action")
                if (action == "reference") {
                    val id = input.getString("fileId")
                    val name = importer.exportName(request, id)
                    present(name, Pending(request.tabId, request.frontRevision, null, { out ->
                        copyReference(request, id, out)
                    }, completion))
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

    private fun copyReference(request: KeelCapabilityRequest, id: String, output: OutputStream) {
        importer.openUpload(request, id).use { file ->
            var offset = 0L
            while (offset < file.size) {
                check(pending?.tab == request.tabId) { "The document closed" }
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
        val previous = transfers[tab]
        require(id > 0 && (previous == null || previous.id == id))
        if (action == "abort") {
            transfers.remove(tab)?.file?.close()
            completion(result(false))
            return
        }
        val transfer = transfers.remove(tab) ?: Transfer(request.frontRevision, id, createSpool())
        val file = transfer.file
        try {
            require(file.length() == input.getLong("offset")) { "Invalid export offset" }
            if (action == "write") {
                withContext(Dispatchers.IO) {
                    val bytes = Base64.decode(input.getString("base64"), Base64.NO_WRAP)
                    require(bytes.size in 1..CHUNK)
                    file.write(bytes)
                }
                check(current(tab, request.frontRevision)) { "The document closed" }
                transfers[tab] = transfer
                completion(result(false))
                return
            }
            require(action == "finish")
            file.seek(0)
            present(input.getString("name"), Pending(tab, request.frontRevision, file, { out ->
                val buffer = ByteArray(CHUNK)
                while (true) {
                    val count = file.read(buffer)
                    if (count < 0) break
                    out.write(buffer, 0, count)
                }
            }, completion))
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
        val item = pending ?: return
        activity.lifecycleScope.launch {
            try {
                check(current(item.tab, item.revision)) { "The document closed" }
                if (uri != null) withContext(Dispatchers.IO) {
                    check(pending === item) { "The document closed" }
                    activity.contentResolver.openOutputStream(uri, "wt")?.use(item.copy)
                        ?: error("Could not open the export destination")
                }
                if (pending === item) item.complete(result(uri != null))
            } catch (error: Exception) {
                if (pending === item) item.complete(KeelCapabilityResult.failure(error.message ?: "Could not write file"))
            } finally {
                if (pending === item) pending = null
                item.source?.close()
            }
        }
    }

    fun closeTab(tab: String) {
        transfers.remove(tab)?.file?.close()
        val item = pending?.takeIf { it.tab == tab } ?: return
        pending = null
        item.source?.close()
        item.complete(KeelCapabilityResult.failure("The document closed"))
    }

    fun close() {
        pending?.let { closeTab(it.tab) }
        transfers.keys.toList().forEach(::closeTab)
    }

    private fun result(saved: Boolean) = KeelCapabilityResult.success(JSONObject().put("saved", saved).toString())

    private companion object {
        const val CHUNK = 256 * 1024
    }
}
