package io.actrium.app.core

import com.facebook.react.ReactPackage
import com.facebook.react.bridge.NativeModule
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.uimanager.ViewManager

class ActriumPackage : ReactPackage {
    override fun createNativeModules(reactContext: ReactApplicationContext): List<NativeModule> {
        return listOf(
            // ActrBridge temporarily removed: old io.actor_rtc SDK is gone,
            // communication layer will be rebuilt on the new io.actrium.actr SDK.
            TabModule(reactContext),
            BrowserDataModule(reactContext),
            UserInfoModule(reactContext),
            EmailModule(reactContext),
            AsrModule(reactContext),
        )
    }

    override fun createViewManagers(reactContext: ReactApplicationContext): List<ViewManager<*, *>> {
        return listOf(
            PhoneNavigationBarViewManager(reactContext)
        )
    }
}
