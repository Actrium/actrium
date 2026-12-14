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
 */
object RendererGuestHolder {
    data class GuestPackage(val code: String, val profileJson: String)

    private val packages = mutableMapOf<String, GuestPackage>()

    @Synchronized
    fun setGuestCode(tabId: String, code: String, profileJson: String) {
        packages[tabId] = GuestPackage(code, profileJson)
    }

    @Synchronized
    fun guestPackage(tabId: String): GuestPackage? = packages[tabId]

    @Synchronized
    fun remove(tabId: String) {
        packages.remove(tabId)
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

    /** Runs the pending embedded-surface re-configuration, if the host
     *  recreated the surface. The Guest Host calls this once its UI settles. */
    @ReactMethod
    fun requestSurfaceReconfigure(tabId: String) {
        RendererService.requestSurfaceReconfigure(tabId)
    }

    @ReactMethod
    fun getGuestCode(tabId: String, promise: Promise) {
        val code = RendererGuestHolder.guestPackage(tabId)?.code
        if (code != null) {
            promise.resolve(code)
        } else {
            promise.reject("NO_GUEST", "No verified guest bundle for tab $tabId in this renderer yet")
        }
    }

    @ReactMethod
    fun getGuestProfile(tabId: String, promise: Promise) {
        val profile = RendererGuestHolder.guestPackage(tabId)?.profileJson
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
