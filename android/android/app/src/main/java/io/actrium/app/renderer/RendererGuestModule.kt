package io.actrium.app.renderer

import com.facebook.react.ReactPackage
import com.facebook.react.bridge.NativeModule
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReactContextBaseJavaModule
import com.facebook.react.bridge.ReactMethod
import com.facebook.react.uimanager.ViewManager

/**
 * Holds the verified guest bundle source for the current renderer process.
 * The renderer loads it from the verified .actr bytes; the JS guest host
 * pulls it once its RN instance is up (which may be after loadPackage).
 */
object RendererGuestHolder {
    @Volatile
    var guestCode: String? = null
        private set

    fun setGuestCode(code: String) {
        guestCode = code
    }
}

/** JS-side entry point: NativeModules.RendererGuestModule.getGuestCode(). */
class RendererGuestModule(reactContext: ReactApplicationContext) :
    ReactContextBaseJavaModule(reactContext) {

    override fun getName(): String = "RendererGuestModule"

    @ReactMethod
    fun getGuestCode(promise: Promise) {
        val code = RendererGuestHolder.guestCode
        if (code != null) {
            promise.resolve(code)
        } else {
            promise.reject("NO_GUEST", "No verified guest bundle in this renderer yet")
        }
    }
}

/** Registered only in `:rendererN` processes (see MainApplication). */
class RendererGuestPackage : ReactPackage {
    override fun createNativeModules(reactContext: ReactApplicationContext): List<NativeModule> =
        listOf(RendererGuestModule(reactContext))

    override fun createViewManagers(reactContext: ReactApplicationContext): List<ViewManager<*, *>> =
        emptyList()
}
