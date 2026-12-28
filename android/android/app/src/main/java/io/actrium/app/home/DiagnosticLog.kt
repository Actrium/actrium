package io.actrium.app.home

import android.content.Context
import android.net.Uri
import android.os.Build
import android.util.Log
import io.actrium.app.BuildConfig
import org.json.JSONObject
import java.io.File
import java.net.URI
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.time.Instant
import java.time.temporal.ChronoUnit
import java.util.UUID
import java.util.concurrent.Executors

internal class DiagnosticFile(directory: File, private val limit: Int = 10 * 1024 * 1024) {
    private val file = File(directory, "errors.jsonl")

    fun append(item: JSONObject, now: Instant = Instant.now()) {
        val line = (item.put("timestamp", now.toString()).toString() + "\n").toByteArray()
        require(line.size <= limit)
        if (file.exists() && (file.length() + line.size > limit ||
                Instant.ofEpochMilli(file.lastModified()).truncatedTo(ChronoUnit.DAYS) != now.truncatedTo(ChronoUnit.DAYS))) {
            compact(minOf(limit - line.size, limit * 9 / 10))
        }
        file.appendBytes(line)
    }

    fun snapshot(): ByteArray = if (file.exists()) compact(limit) else byteArrayOf()

    private fun compact(maxBytes: Int): ByteArray {
        val cutoff = Instant.now().minus(7, ChronoUnit.DAYS)
        val lines = ArrayDeque<ByteArray>()
        var size = 0
        for (line in file.readLines().asReversed()) {
            val bytes = (line + "\n").toByteArray()
            if (size + bytes.size > maxBytes) break
            if (Instant.parse(JSONObject(line).getString("timestamp")) < cutoff) continue
            lines.addFirst(bytes)
            size += bytes.size
        }
        val temp = File(file.parentFile, "errors.tmp")
        temp.outputStream().use { out -> lines.forEach { out.write(it) } }
        Files.move(temp.toPath(), file.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
        return file.readBytes()
    }
}

internal object DiagnosticLog {
    private val worker = Executors.newSingleThreadExecutor()
    private val sensitive = Regex("""(?i)(?:https?|actr|file|wss?)://\S+|ri_\S+|[a-z0-9+/=_-]{48,}|(?:authorization|bearer|cookie|password|secret|token|invite|api[_-]?key|payloadBase64).*""")

    fun rendererReport(input: JSONObject): JSONObject {
        val id = input.getString("errorId")
        val source = input.getString("source")
        val code = input.getString("code")
        require(id.matches(Regex("(TAB|SVC)_00[12]_[A-F0-9]{8}")))
        require(source == "keel-host" || source == "renderer")
        require(code.matches(Regex("[a-zA-Z0-9_.-]{1,80}")))
        return report(id, source, code, input.getString("message"), input.optString("tabUrl"))
    }

    private fun address(value: String): String {
        val uri = try { URI(value) } catch (_: java.net.URISyntaxException) { return "" }
        return when (uri.scheme) {
            "actr", "https", "http" -> uri.host?.let { uri.scheme + "://" + it + uri.rawPath.orEmpty() }.orEmpty()
            "file" -> "file:///" + uri.path.orEmpty().substringAfterLast('/')
            else -> ""
        }
    }

    private fun report(id: String, source: String, code: String, message: String, url: String) =
        JSONObject().put("errorId", id).put("source", source).put("code", code)
            .put("message", sensitive.replace(message.take(2048), "[redacted]"))
            .put("tabUrl", address(url.take(512)))

    fun failure(context: Context, url: String, message: String, code: String = "GUEST_START_FAILED"): String {
        val prefix = if (code == "GUEST_ROOT_CRASHED") "TAB_002_" else "TAB_001_"
        val id = prefix + UUID.randomUUID().toString().take(8).uppercase()
        save(context, report(id, "native", code, message, url))
        return "App temporarily unavailable. Please try again later. $id"
    }

    fun save(context: Context, item: JSONObject) {
        val app = context.applicationContext
        worker.execute {
            try {
                item.put("platform", "Android").put("osVersion", Build.VERSION.RELEASE)
                    .put("appVersion", BuildConfig.VERSION_NAME)
                DiagnosticFile(app.noBackupFilesDir).append(item)
            } catch (e: Exception) {
                Log.e("DiagnosticLog", "Could not save error report", e)
            }
        }
    }

    fun export(context: Context, uri: Uri, onFailure: () -> Unit) {
        val app = context.applicationContext
        worker.execute {
            try {
                val data = DiagnosticFile(app.noBackupFilesDir).snapshot()
                checkNotNull(app.contentResolver.openOutputStream(uri, "wt")).use { it.write(data) }
            } catch (e: Exception) {
                Log.e("DiagnosticLog", "Could not export logs", e)
                app.mainExecutor.execute { onFailure() }
            }
        }
    }
}
