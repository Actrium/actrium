package io.actrium.app.renderer

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.view.SurfaceControlViewHost
import android.view.SurfaceView
import io.actrium.app.core.log.AppLog
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * Host-side renderer process pool, mirroring the macOS RendererProcessPool:
 *
 *  - a tab is assigned to a process by fingerprint (publisher domain);
 *    tabs of the same fingerprint share a process, different fingerprints
 *    are process-isolated;
 *  - fixed slots (`:renderer0..3`); a free slot is used first, otherwise an
 *    idle slot (no tabs) is evicted;
 *  - process death is surfaced through the ServiceConnection and reported to
 *    [onRendererCrashed] so the shell can offer a reload.
 */
class RendererProcessPool(
    private val context: Context,
    private val onRendererCrashed: (fingerprint: String, tabIds: Set<String>) -> Unit,
) {

    private val appContext = context.applicationContext
    private val executor = Executors.newSingleThreadExecutor()
    private val mainHandler = Handler(Looper.getMainLooper())

    private class Slot(val serviceClass: Class<out RendererService>) {
        var service: IRendererService? = null
        var connection: ServiceConnection? = null
        var fingerprint: String? = null
        val tabIds = mutableSetOf<String>()
        var binding = false
    }

    private val slots = listOf(
        Slot(RendererService0::class.java),
        Slot(RendererService1::class.java),
        Slot(RendererService2::class.java),
        Slot(RendererService3::class.java),
    )

    /**
     * Attaches [tabId] to its fingerprint's process, embeds the renderer's
     * SurfacePackage into [surfaceView], then feeds the verified package to
     * the renderer. Blocking work happens on the pool executor; SurfaceView
     * mutation happens on the main thread.
     */
    fun attach(
        tabId: String,
        fingerprint: String,
        surfaceView: SurfaceView,
        packageBytes: ByteArray? = null,
        profileJson: String? = null,
    ) {
        executor.execute {
            try {
                val slot = acquireSlot(tabId, fingerprint)
                val service = slot.service ?: error("renderer slot unavailable")
                val width = surfaceView.width.takeIf { it > 0 } ?: surfaceView.holder.surfaceFrame.width()
                val height = surfaceView.height.takeIf { it > 0 } ?: surfaceView.holder.surfaceFrame.height()
                val config = Bundle().apply { putString("fingerprint", fingerprint) }
                val result = service.attachTab(
                    tabId,
                    surfaceView.hostToken,
                    width,
                    height,
                    config,
                )
                val surfacePackage = result.getParcelable(
                    RendererService.KEY_SURFACE_PACKAGE,
                    SurfaceControlViewHost.SurfacePackage::class.java,
                ) ?: error("renderer returned no SurfacePackage")
                mainHandler.post {
                    surfaceView.setChildSurfacePackage(surfacePackage)
                    AppLog.i(TAG) { "embedded tab $tabId ($fingerprint) into host surface" }
                }
                if (packageBytes != null) {
                    feedPackage(service, tabId, packageBytes, profileJson)
                }
            } catch (e: Exception) {
                AppLog.e(TAG, e) { "failed to attach tab $tabId ($fingerprint)" }
            }
        }
    }

    /** Ships verified bytes over an fd; the renderer closes it after reading. */
    private fun feedPackage(
        service: IRendererService,
        tabId: String,
        packageBytes: ByteArray,
        profileJson: String?,
    ) {
        val temp = File.createTempFile("guest-feed", ".actr", appContext.cacheDir)
        try {
            temp.writeBytes(packageBytes)
            val fd = ParcelFileDescriptor.open(temp, ParcelFileDescriptor.MODE_READ_ONLY)
            service.loadPackage(tabId, fd, profileJson)
        } finally {
            temp.delete()
        }
    }

    fun setViewport(tabId: String, width: Int, height: Int) {
        executor.execute {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@execute
            runCatching { slot.service?.setViewport(tabId, width, height) }
        }
    }

    fun closeTab(tabId: String) {
        executor.execute {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@execute
            runCatching { slot.service?.closeTab(tabId) }
            slot.tabIds.remove(tabId)
        }
    }

    fun shutdown() {
        executor.execute {
            slots.forEach { slot ->
                slot.connection?.let { runCatching { appContext.unbindService(it) } }
                slot.connection = null
                slot.service = null
                slot.fingerprint = null
                slot.tabIds.clear()
            }
        }
        executor.shutdown()
    }

    // ---- slot management (pool executor only) ----

    private fun acquireSlot(tabId: String, fingerprint: String): Slot {
        // Same tab re-attaching: reuse its slot.
        slots.firstOrNull { tabId in it.tabIds }?.let { return it }
        // Same fingerprint: share the process (site model).
        slots.firstOrNull { it.fingerprint == fingerprint && it.service != null }?.let { slot ->
            slot.tabIds += tabId
            return slot
        }
        // Free slot.
        val slot = slots.firstOrNull { it.service == null && it.tabIds.isEmpty() }
            ?: evictIdleSlot(fingerprint)
        bindSlot(slot, fingerprint)
        slot.tabIds += tabId
        return slot
    }

    private fun evictIdleSlot(fingerprint: String): Slot {
        val idle = slots.firstOrNull { it.tabIds.isEmpty() && it.service != null }
            ?: throw IllegalStateException("Renderer process pool is full (all slots host tabs)")
        AppLog.i(TAG) { "evicting idle renderer ${idle.fingerprint} for $fingerprint" }
        idle.connection?.let { runCatching { appContext.unbindService(it) } }
        idle.connection = null
        idle.service = null
        idle.fingerprint = null
        return idle
    }

    private fun bindSlot(slot: Slot, fingerprint: String) {
        if (slot.service != null) {
            slot.fingerprint = fingerprint
            return
        }
        val latch = CountDownLatch(1)
        val connection = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName, binder: IBinder) {
                slot.service = IRendererService.Stub.asInterface(binder)
                slot.fingerprint = fingerprint
                slot.binding = false
                latch.countDown()
            }

            override fun onServiceDisconnected(name: ComponentName) {
                handleProcessDeath(slot)
            }

            override fun onBindingDied(name: ComponentName) {
                handleProcessDeath(slot)
            }

            override fun onNullBinding(name: ComponentName) {
                slot.binding = false
                latch.countDown()
            }
        }
        slot.binding = true
        val intent = Intent(appContext, slot.serviceClass)
        check(appContext.bindService(intent, connection, Context.BIND_AUTO_CREATE)) {
            "bindService failed for ${slot.serviceClass.simpleName}"
        }
        slot.connection = connection
        check(latch.await(BIND_TIMEOUT_SECONDS, TimeUnit.SECONDS)) {
            "renderer process did not become ready in time"
        }
        check(slot.service != null) { "renderer returned a null binding" }
    }

    private fun handleProcessDeath(slot: Slot) {
        val fingerprint = slot.fingerprint ?: return
        val affectedTabs = slot.tabIds.toSet()
        AppLog.e(TAG) { "renderer process died: $fingerprint, tabs=$affectedTabs" }
        slot.service = null
        slot.fingerprint = null
        slot.tabIds.clear()
        slot.connection = null
        mainHandler.post { onRendererCrashed(fingerprint, affectedTabs) }
    }

    companion object {
        private const val TAG = "RendererProcessPool"
        private const val BIND_TIMEOUT_SECONDS = 15L
    }
}
