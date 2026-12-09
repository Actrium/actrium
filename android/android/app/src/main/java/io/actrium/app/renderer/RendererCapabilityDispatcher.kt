package io.actrium.app.renderer

import android.os.ParcelFileDescriptor
import com.facebook.react.bridge.Promise
import java.io.File
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

/** Renderer-side pending-call registry for the host capability channel. */
internal object RendererCapabilityDispatcher {
    fun interface Transport {
        fun request(
            tabId: String,
            frontRevision: String,
            requestId: String,
            moduleId: String,
            method: String,
            payloadFd: ParcelFileDescriptor,
        )
    }

    private val lock = Any()
    private var transport: Transport? = null
    private val pending = ConcurrentHashMap<String, Promise>()

    fun setTransport(value: Transport?) {
        val rejected = synchronized(lock) {
            transport = value
            if (value == null) {
                pending.keys.mapNotNull { requestId -> pending.remove(requestId) }
            } else {
                emptyList()
            }
        }
        rejected.forEach {
            it.reject("RENDERER_CLOSED", "The renderer capability channel is closed")
        }
    }

    fun request(
        cacheDir: File,
        tabId: String,
        frontRevision: String,
        moduleId: String,
        method: String,
        payloadJson: String,
        promise: Promise,
    ) {
        val requestId = UUID.randomUUID().toString()
        val currentTransport = synchronized(lock) {
            transport?.also { pending[requestId] = promise }
        }
        if (currentTransport == null) {
            promise.reject("CAPABILITY_UNAVAILABLE", "The host capability channel is not ready")
            return
        }
        try {
            CapabilityPayloadIO.write(cacheDir, payloadJson).use { fd ->
                currentTransport.request(tabId, frontRevision, requestId, moduleId, method, fd)
            }
        } catch (e: Exception) {
            pending.remove(requestId)?.reject(
                "CAPABILITY_TRANSPORT",
                "Could not send the capability request",
                e,
            )
        }
    }

    fun resolve(requestId: String, success: Boolean, payload: String) {
        val promise = pending.remove(requestId) ?: return
        if (success) {
            promise.resolve(payload)
        } else {
            promise.reject("CAPABILITY_FAILED", payload)
        }
    }
}
