package io.actrium.app.home

import android.app.Service
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.pdf.PdfRenderer
import android.os.IBinder
import android.os.ParcelFileDescriptor
import kotlin.math.sqrt

internal fun pdfRasterSize(width: Int, height: Int, requested: Int): Pair<Int, Int> {
    require(width > 0 && height > 0 && requested > 0)
    val scale = minOf(
        requested.toDouble() / width,
        4096.0 / maxOf(width, height),
        sqrt(2_000_000.0 / (width.toDouble() * height)),
    )
    return maxOf(1, (width * scale).toInt()) to maxOf(1, (height * scale).toInt())
}

/** Each isolated binding owns one document. Only a read-only descriptor crosses the process boundary. */
class GuestPdfService : Service() {
    private var renderer: PdfRenderer? = null
    private var closed = false
    private val binder = object : IGuestPdf.Stub() {
        override fun openDocument(descriptor: ParcelFileDescriptor): Int = synchronized(this@GuestPdfService) {
            val pdf = try {
                check(!closed && renderer == null)
                PdfRenderer(descriptor)
            } catch (error: Exception) {
                descriptor.close()
                throw IllegalStateException("Could not load the PDF", error)
            }
            renderer = pdf
            pdf.pageCount
        }

        override fun renderPage(index: Int, targetWidth: Int): Bitmap = synchronized(this@GuestPdfService) {
            checkNotNull(renderer).openPage(index).use { page ->
                val (width, height) = pdfRasterSize(page.width, page.height, targetWidth)
                val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
                try {
                    bitmap.eraseColor(Color.WHITE)
                    page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                    // Immutable bitmaps can be transferred through shared memory by Binder.
                    if (android.os.Build.VERSION.SDK_INT >= 31) bitmap.asShared()
                    else checkNotNull(bitmap.copy(Bitmap.Config.ARGB_8888, false))
                } finally {
                    bitmap.recycle()
                }
            }
        }
    }

    override fun onBind(intent: Intent): IBinder = binder

    override fun onDestroy() {
        synchronized(this) {
            closed = true
            renderer?.close()
            renderer = null
        }
        super.onDestroy()
    }
}
