package io.actrium.app.home

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.graphics.Bitmap
import android.os.IBinder
import android.util.Base64
import java.io.ByteArrayOutputStream
import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.json.JSONObject

/** One isolated renderer for the active PDF in a tab. The Host RN surface owns the visible page cache. */
internal class GuestPdfPreview(
    private val context: Context,
    private val file: GuestSelectedFile,
) : ServiceConnection {
    val fileId get() = file.fileId
    private val ready = CompletableDeferred<IGuestPdf>()
    private val serial = Mutex()
    private var count = 0
    private var bound = false
    private var closed = false

    suspend fun page(index: Int): String = serial.withLock {
        check(!closed) { "PDF preview closed" }
        require(index in 0 until 100_000)
        if (!bound) {
            bound = context.bindIsolatedService(
                Intent(context, GuestPdfService::class.java), Context.BIND_AUTO_CREATE,
                UUID.randomUUID().toString().replace("-", ""), context.mainExecutor, this,
            )
            check(bound) { "Could not start PDF renderer" }
        }
        val pdf = withTimeout(10_000) { ready.await() }
        withContext(Dispatchers.IO) {
            if (count == 0) count = file.openBorrowed().use { pdf.openDocument(it) }
            check(count in 1..100_000 && index < count) { "Invalid PDF page" }
            val bitmap = pdf.renderPage(index, 1600)
            try {
                val output = ByteArrayOutputStream()
                check(bitmap.compress(Bitmap.CompressFormat.JPEG, 86, output))
                check(output.size() <= 2 * 1024 * 1024) { "PDF page exceeds the preview limit" }
                JSONObject().put("count", count).put("width", bitmap.width).put("height", bitmap.height)
                    .put("base64", Base64.encodeToString(output.toByteArray(), Base64.NO_WRAP)).toString()
            } finally {
                bitmap.recycle()
            }
        }
    }

    override fun onServiceConnected(name: ComponentName, service: IBinder) {
        ready.complete(IGuestPdf.Stub.asInterface(service))
    }

    override fun onServiceDisconnected(name: ComponentName) = close()
    override fun onBindingDied(name: ComponentName) = close()
    override fun onNullBinding(name: ComponentName) = close()

    fun close() {
        closed = true
        ready.completeExceptionally(IllegalStateException("PDF renderer disconnected"))
        if (bound) {
            bound = false
            context.unbindService(this)
        }
    }
}
