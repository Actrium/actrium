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
 * Holds the verified guest bundle source for the current renderer process.
 * The renderer loads it from the verified .actr bytes; the JS guest host
 * pulls it once its RN instance is up (which may be after loadPackage).
 */
object RendererGuestHolder {
    data class GuestPackage(val code: String, val profileJson: String)

    @Volatile
    var guestPackage: GuestPackage? = null
        private set

    fun setGuestCode(code: String, profileJson: String) {
        guestPackage = GuestPackage(code, profileJson)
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

    @ReactMethod
    fun getGuestCode(promise: Promise) {
        val code = RendererGuestHolder.guestPackage?.code
        if (code != null) {
            promise.resolve(code)
        } else {
            promise.reject("NO_GUEST", "No verified guest bundle in this renderer yet")
        }
    }

    @ReactMethod
    fun getGuestProfile(promise: Promise) {
        val profile = RendererGuestHolder.guestPackage?.profileJson
        if (profile != null) {
            promise.resolve(profile)
        } else {
            promise.reject("NO_GUEST", "No verified guest metadata in this renderer yet")
        }
    }

    /** Sends one Keel host-module invocation to the host process. The request
     *  is asynchronous because UI actions and Service RPC cannot block JS. */
    @ReactMethod
    fun invokeCapability(
        tabId: String,
        moduleId: String,
        method: String,
        payloadJson: String,
        promise: Promise,
    ) {
        RendererCapabilityDispatcher.request(
            cacheDir = reactApplicationContext.cacheDir,
            tabId = tabId,
            moduleId = moduleId,
            method = method,
            payloadJson = payloadJson,
            promise = promise,
        )
    }
}

/** Registered only in `:rendererN` processes (see MainApplication). */
class RendererGuestPackage : ReactPackage {
    override fun createNativeModules(reactContext: ReactApplicationContext): List<NativeModule> =
        listOf(RendererGuestModule(reactContext))

    override fun createViewManagers(reactContext: ReactApplicationContext): List<ViewManager<*, *>> =
        emptyList()
}
