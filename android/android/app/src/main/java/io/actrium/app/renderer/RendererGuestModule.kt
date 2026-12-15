package io.actrium.app.renderer

import com.facebook.react.ReactPackage
import com.facebook.react.bridge.NativeModule
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReactContextBaseJavaModule
import com.facebook.react.bridge.ReactMethod
import com.facebook.react.modules.core.DeviceEventManagerModule
import com.facebook.react.uimanager.ViewManager
import java.lang.ref.WeakReference

/**
 * Holds the verified guest bundle source per tab in this renderer process.
 * The renderer loads each package from the verified .actr bytes; the JS guest
 * host pulls its own tab's bundle once its RN instance is up (which may be
 * after loadPackage). Keyed by tabId because one process hosts multiple tabs
 * of the same fingerprint — a single slot would let a later tab's package
 * overwrite a not-yet-started tab's code and capability declarations.
 *
 * A replacement root starts while the previous Guest is still mounted, so
 * its package is staged as a candidate keyed by attachment ID and only
 * promoted to the tab's displayed package once the commit wins its swap. An
 * abandoned candidate is dropped, and every reader of the tab keeps
 * resolving the Guest that is actually mounted.
 */
internal object RendererGuestHolder {
    data class GuestPackage(val code: String, val profileJson: String)

    private val displayed = mutableMapOf<String, GuestPackage>()
    private val candidates = mutableMapOf<PackageKey, GuestPackage>()

    /** Stages the replacement for [key]'s candidate root. The tab's
     *  displayed package keeps serving every other reader until the swap. */
    @Synchronized
    fun stageCandidate(key: PackageKey, code: String, profileJson: String) {
        candidates[key] = GuestPackage(code, profileJson)
    }

    /** Resolves the package for a root: its own candidate while the commit
     *  is still starting, otherwise the tab's displayed package. */
    @Synchronized
    fun guestPackage(tabId: String, attachmentId: String?): GuestPackage? {
        val candidate = attachmentId?.takeIf { it.isNotEmpty() }
            ?.let { candidates[PackageKey(tabId, it)] }
        return candidate ?: displayed[tabId]
    }

    /** Publishes the claimed candidate as the tab's displayed package. */
    @Synchronized
    fun promoteCandidate(key: PackageKey) {
        val candidate = candidates.remove(key) ?: return
        displayed[key.tabId] = candidate
    }

    /** Drops a candidate whose commit was abandoned before the swap. */
    @Synchronized
    fun discardCandidate(key: PackageKey) {
        candidates.remove(key)
    }

    @Synchronized
    fun remove(tabId: String) {
        displayed.remove(tabId)
        candidates.keys.removeIf { it.tabId == tabId }
    }
}

/** Process-local native event source consumed through NativeEventEmitter. */
internal object RendererGuestEventEmitter {
    private var context = WeakReference<ReactApplicationContext>(null)

    @Synchronized
    fun attach(value: ReactApplicationContext) {
        context = WeakReference(value)
    }

    @Synchronized
    fun detach(value: ReactApplicationContext) {
        if (context.get() === value) context.clear()
    }

    fun emit(eventName: String, payloadJson: String) {
        val reactContext = synchronized(this) { context.get() } ?: return
        reactContext.runOnJSQueueThread {
            if (reactContext.hasActiveReactInstance()) {
                reactContext.getJSModule(DeviceEventManagerModule.RCTDeviceEventEmitter::class.java)
                    .emit(eventName, payloadJson)
            }
        }
    }
}

/** JS-side entry point: NativeModules.RendererGuestModule.getGuestCode(). */
class RendererGuestModule(reactContext: ReactApplicationContext) :
    ReactContextBaseJavaModule(reactContext) {

    init {
        RendererGuestEventEmitter.attach(reactContext)
    }

    override fun invalidate() {
        RendererGuestEventEmitter.detach(reactApplicationContext)
        super.invalidate()
    }

    override fun getName(): String = "RendererGuestModule"

    @ReactMethod
    fun addListener(eventName: String) = Unit

    @ReactMethod
    fun removeListeners(count: Int) = Unit

    /** The Guest Host's settle repaint: recover the embedded surface if the
     *  host recreated it. No-op when nothing is pending. */
    @ReactMethod
    fun requestSurfaceReconfigure(tabId: String) {
        RendererService.requestSurfaceReconfigure(tabId)
    }

    @ReactMethod
    fun getGuestCode(tabId: String, attachmentId: String?, promise: Promise) {
        val code = RendererGuestHolder.guestPackage(tabId, attachmentId)?.code
        if (code != null) {
            promise.resolve(code)
        } else {
            promise.reject("NO_GUEST", "No verified guest bundle for tab $tabId in this renderer yet")
        }
    }

    @ReactMethod
    fun getGuestProfile(tabId: String, attachmentId: String?, promise: Promise) {
        val profile = RendererGuestHolder.guestPackage(tabId, attachmentId)?.profileJson
        if (profile != null) {
            promise.resolve(profile)
        } else {
            promise.reject("NO_GUEST", "No verified guest metadata for tab $tabId in this renderer yet")
        }
    }

    /** Sends one Keel host-module invocation to the host process. The request
     *  is asynchronous because UI actions and Service RPC cannot block JS. */
    @ReactMethod
    fun invokeCapability(
        tabId: String,
        frontRevision: String,
        moduleId: String,
        method: String,
        payloadJson: String,
        promise: Promise,
    ) {
        RendererCapabilityDispatcher.request(
            cacheDir = reactApplicationContext.cacheDir,
            tabId = tabId,
            frontRevision = frontRevision,
            moduleId = moduleId,
            method = method,
            payloadJson = payloadJson,
            promise = promise,
        )
    }

    /** Reports host-owned guest scroll positions over the verified tab channel. */
    @ReactMethod
    fun reportViewState(
        tabId: String,
        frontRevision: String,
        payloadJson: String,
        promise: Promise,
    ) {
        RendererCapabilityDispatcher.request(
            cacheDir = reactApplicationContext.cacheDir,
            tabId = tabId,
            frontRevision = frontRevision,
            moduleId = "host:tab",
            method = "reportViewState",
            payloadJson = payloadJson,
            promise = promise,
        )
    }
}

/** Registered only in `:rendererN` processes (see MainApplication). */
class RendererGuestPackage : ReactPackage {
    override fun createNativeModules(reactContext: ReactApplicationContext): List<NativeModule> =
        listOf(
            RendererGuestModule(reactContext),
            RendererGuestMenuModule(reactContext),
        )

    override fun createViewManagers(reactContext: ReactApplicationContext): List<ViewManager<*, *>> =
        emptyList()
}
