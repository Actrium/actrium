package io.actrium.app

import android.app.Application
import io.actrium.app.core.CellularDns
import io.actrium.app.renderer.RendererGuestPackage
import com.th3rdwave.safeareacontext.SafeAreaContextPackage
import com.facebook.react.PackageList
import com.facebook.react.ReactApplication
import com.facebook.react.ReactHost
import com.facebook.react.ReactNativeHost
import com.facebook.react.ReactPackage
import com.facebook.react.defaults.DefaultNewArchitectureEntryPoint.load
import com.facebook.react.defaults.DefaultReactHost.getDefaultReactHost
import com.facebook.react.defaults.DefaultReactNativeHost
import com.facebook.react.modules.network.OkHttpClientProvider
import com.facebook.react.soloader.OpenSourceMergedSoMapping
import com.facebook.soloader.SoLoader

class MainApplication : Application(), ReactApplication {

    override val reactNativeHost: ReactNativeHost =
        object : DefaultReactNativeHost(this) {
            override fun getPackages(): List<ReactPackage> =
                PackageList(this).packages.apply {
                    // Packages that cannot be autolinked yet can be added manually here, for example:
                    // add(MyReactNativePackage())
                    add(SafeAreaContextPackage())
                    // KeelSandboxNativePackage is autolinked; do not add it manually.
                    if (isRendererProcess()) {
                        // Only renderer processes serve the verified guest bundle to JS.
                        add(RendererGuestPackage())
                    }
                }

            override fun getJSMainModuleName(): String = "index"

            override fun getUseDeveloperSupport(): Boolean = BuildConfig.DEBUG

            override val isNewArchEnabled: Boolean = BuildConfig.IS_NEW_ARCHITECTURE_ENABLED
            override val isHermesEnabled: Boolean = BuildConfig.IS_HERMES_ENABLED
        }

    override val reactHost: ReactHost
        get() = getDefaultReactHost(applicationContext, reactNativeHost)

    override fun onCreate() {
        super.onCreate()
        if (android.os.Process.isIsolated()) return
        // The Verifier reads the Host capability catalog from the installed
        // archive. A split install has no single APK, so it stays unattested.
        if (applicationInfo.splitSourceDirs.isNullOrEmpty()) {
            android.system.Os.setenv("ACTRIUM_HOST_APK", applicationInfo.sourceDir, true)
        } else {
            android.system.Os.unsetenv("ACTRIUM_HOST_APK")
        }
        SoLoader.init(this, OpenSourceMergedSoMapping)
        // RN networking prefers IPv4 over IPv6 in every process. Installing a
        // client factory keeps the behavior of the removed OkHttp DNS bytecode
        // transform without a custom buildSrc plugin.
        OkHttpClientProvider.setOkHttpClientFactory {
            OkHttpClientProvider.createClientBuilder(applicationContext)
                .dns(CellularDns())
                .build()
        }
        if (BuildConfig.IS_NEW_ARCHITECTURE_ENABLED) {
            // If you opted-in for the New Architecture, we load the native entry point for this app.
            load()
        }
    }

    companion object {
        /** True inside `:rendererN` processes (site-isolated guest rendering). */
        fun isRendererProcess(): Boolean =
            Application.getProcessName().contains(":renderer")
    }
}
