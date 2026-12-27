package io.actrium.app.renderer

import android.graphics.Bitmap
import android.widget.ImageView
import androidx.annotation.Keep
import com.facebook.react.bridge.Arguments
import com.facebook.react.uimanager.SimpleViewManager
import com.facebook.react.uimanager.ThemedReactContext
import com.facebook.react.uimanager.UIManagerHelper
import com.facebook.react.uimanager.annotations.ReactProp
import com.facebook.react.uimanager.events.Event
import java.nio.ByteBuffer

private class RasterError(surface: Int, tag: Int) : Event<RasterError>(surface, tag) {
    override fun getEventName() = "topRasterError"
    override fun getEventData() = Arguments.createMap()
}

internal class ActriumSvgManager : SimpleViewManager<ActriumSvgView>() {
    override fun getName() = "ActriumSvg"

    override fun createViewInstance(context: ThemedReactContext) = ActriumSvgView(context)

    @ReactProp(name = "xml")
    fun setXml(view: ActriumSvgView, xml: String?) = view.update(xml, view.align)

    @ReactProp(name = "align", defaultInt = 1)
    fun setAlign(view: ActriumSvgView, align: Int) = view.update(view.xml, align)

    override fun getExportedCustomDirectEventTypeConstants(): MutableMap<String, Any> =
        mutableMapOf("topRasterError" to mapOf("registrationName" to "onRasterError"))

    override fun onDropViewInstance(view: ActriumSvgView) {
        view.update(null, 1)
        super.onDropViewInstance(view)
    }
}

@Keep
internal class ActriumSvgView(private val react: ThemedReactContext) : ImageView(react) {
    companion object {
        init {
            System.loadLibrary("actrium_svg")
        }
    }

    var xml: String? = null
        private set
    var align = 1
        private set
    private var generation = 0L
    private var ticket = 0L
    private val request = Runnable { render() }

    private external fun submit(xml: String, width: Int, height: Int, align: Int, generation: Long): Long
    private external fun cancel(ticket: Long)

    fun update(source: String?, alignment: Int) {
        if (xml == source && align == alignment) return
        if (source != xml) setImageDrawable(null)
        xml = source
        align = alignment
        schedule()
    }

    private fun retire() {
        removeCallbacks(request)
        generation++
        if (ticket != 0L) cancel(ticket)
        ticket = 0
    }

    private fun schedule() {
        retire()
        if (isAttachedToWindow && xml != null && width > 0 && height > 0) post(request)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        schedule()
    }

    override fun onDetachedFromWindow() {
        retire()
        super.onDetachedFromWindow()
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        schedule()
    }

    private fun render() {
        val source = xml ?: return
        ticket = submit(source, width, height, align, generation)
        if (ticket == 0L) fail()
    }

    private fun fail() {
        UIManagerHelper.getEventDispatcherForReactTag(react, id)
            ?.dispatchEvent(RasterError(UIManagerHelper.getSurfaceId(this), id))
    }

    // JNI calls on the renderer thread. Only the copied bitmap outlives this callback.
    @Keep
    private fun onPixels(version: Long, w: Int, h: Int, bytes: ByteBuffer?) {
        val image = bytes?.let {
            Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888).apply { copyPixelsFromBuffer(it) }
        }
        react.runOnUiQueueThread {
            if (generation == version && isAttachedToWindow) {
                ticket = 0
                if (image == null) fail() else setImageBitmap(image)
            }
        }
    }
}
