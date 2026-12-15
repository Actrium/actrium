package io.actrium.app.home

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.graphics.Color
import android.graphics.pdf.PdfDocument
import android.os.IBinder
import android.os.ParcelFileDescriptor
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class GuestPdfInstrumentedTest {
    @Test
    fun isolatedRendererReadsTwoPagesAfterTheCallerClosesItsDescriptor() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val file = File.createTempFile("preview", ".pdf", context.cacheDir)
        val ready = CompletableFuture<IGuestPdf>()
        val connection = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName, binder: IBinder) {
                ready.complete(IGuestPdf.Stub.asInterface(binder))
            }

            override fun onServiceDisconnected(name: ComponentName) {
                ready.completeExceptionally(IllegalStateException("PDF renderer disconnected"))
            }
        }
        var bound = false
        try {
            val doc = PdfDocument()
            try {
                for (index in 1..2) {
                    val page = doc.startPage(PdfDocument.PageInfo.Builder(400, 600, index).create())
                    page.canvas.drawColor(if (index == 1) Color.RED else Color.BLUE)
                    doc.finishPage(page)
                }
                file.outputStream().use { doc.writeTo(it) }
            } finally {
                doc.close()
            }
            bound = context.bindIsolatedService(
                Intent(context, GuestPdfService::class.java), Context.BIND_AUTO_CREATE,
                "previewtest", context.mainExecutor, connection,
            )
            assertTrue(bound)
            val pdf = ready.get(10, TimeUnit.SECONDS)
            ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).use {
                assertEquals(2, pdf.openDocument(it))
            }
            assertEquals(Color.RED, pdf.renderPage(0, 1000).getPixel(30, 30))
            assertEquals(Color.BLUE, pdf.renderPage(1, 800).getPixel(30, 30))
        } finally {
            if (bound) context.unbindService(connection)
            file.delete()
        }
    }
}
