package io.actrium.app.renderer

import android.app.Service
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.hardware.display.DisplayManager
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.view.Display
import android.view.SurfaceControlViewHost
import android.widget.FrameLayout
import com.facebook.react.ReactApplication
import com.facebook.react.ReactRootView
import io.actrium.app.BuildConfig
import io.actrium.app.core.log.AppLog
import org.json.JSONObject
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import java.util.zip.ZipFile

/**
 * Runs in a dedicated `:rendererN` process. Hosts one or more tabs of the
 * SAME fingerprint (publisher domain); different fingerprints never share a
 * process (site isolation, mirroring the macOS RendererProcessPool).
 *
 * Each tab's view is embedded into the host through SurfaceControlViewHost:
 * the renderer sets the root view, hands out a SurfacePackage, and the host
 * attaches it to its SurfaceView. Input is dispatched by the system according
 * to the SurfaceControl's on-screen placement.
 *
 * The root view is a ReactRootView running the ActriumGuestHost component;
 * the verified guest bundle arrives via loadPackage and is served to JS by
 * [RendererGuestModule].
 */
open class RendererService : Service() {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val tabs = ConcurrentHashMap<String, TabSurface>()
    private val stagedPackages = ConcurrentHashMap<PackageKey, StagedPackage>()
    private val surfaceRecovery = EmbeddedSurfaceRecovery(
        post = { block -> mainHandler.post { block() } },
        postDelayed = { block, delayMs -> mainHandler.postDelayed({ block() }, delayMs) },
        currentTab = { tabs[it] },
    )
    private val commitQueue = GuestCommitQueue(
        post = { block -> mainHandler.post { block() } },
        isMainThread = { Looper.myLooper() == Looper.getMainLooper() },
        deadlineMs = TimeUnit.SECONDS.toMillis(ATTACH_TIMEOUT_SECONDS),
    )

    @Volatile
    private var host: IRendererHost? = null

    private data class StagedPackage(
        val frontRevision: String,
        val code: String,
        val profileJson: String,
    )

    private class TabSurface(
        val scvh: SurfaceControlViewHost,
        /** Stable root installed into the SCVH; committed Guests swap in as
         *  its child because ViewRootImpl installs an SCVH root only once. */
        val container: FrameLayout,
        var view: ReactRootView,
        val hostToken: IBinder?,
        override var width: Int,
        override var height: Int,
        /** A real re-configuration is still owed before frames reach the
         *  screen. Set on attach and on surface recreation. Main thread only. */
        override var needsReconfigure: Boolean = false,
        /** A bounded fallback recovery is armed; cleared when it runs. */
        override var deadlineScheduled: Boolean = false,
        /** Monotonic per-recovery marker; stale deadlines are dropped. Read
         *  from the settle path off the main thread, so it is volatile. */
        @Volatile
        override var recoveryGeneration: Int = 0,
    ) : ReconfigurableSurface {
        override fun relayout(width: Int, height: Int) = scvh.relayout(width, height)

        override fun requestLayout() = view.requestLayout()
    }

    private val binder = object : IRendererService.Stub() {
        override fun attachTab(
            tabId: String,
            hostToken: IBinder?,
            width: Int,
            height: Int,
            config: Bundle?,
        ): Bundle = runOnMainAndWait {
            val frontRevision = config?.getString("frontRevision")?.takeIf { it.isNotEmpty() }
                ?: error("The Front revision is missing")
            val existing = tabs[tabId]
            if (existing != null) RendererGuestMenus.dismiss(tabId)
            if (existing != null && existing.hostToken == hostToken) {
                existing.width = width
                existing.height = height
                existing.scvh.relayout(width, height)
                return@runOnMainAndWait Bundle().apply {
                    putParcelable(KEY_SURFACE_PACKAGE, existing.scvh.surfacePackage)
                }
            }
            // A recreated host Activity supplies a new input token. Release
            // only the old surface host; ViewRootImpl detaches the React root
            // so the same running Guest can be embedded in the new host.
            val display = getSystemService(DisplayManager::class.java)
                .getDisplay(Display.DEFAULT_DISPLAY)
            val displayContext = createDisplayContext(display)
            val view = existing?.view
                ?: buildGuestView(displayContext, tabId, frontRevision, attachmentId = null)
            existing?.container?.removeView(view)
            existing?.scvh?.release()
            val container = FrameLayout(displayContext)
            container.addView(
                view,
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.MATCH_PARENT,
                    FrameLayout.LayoutParams.MATCH_PARENT,
                ),
            )
            val scvh = SurfaceControlViewHost(displayContext, display, hostToken)
            scvh.setView(container, width, height)
            val tab = TabSurface(scvh, container, view, hostToken, width, height)
            tabs[tabId] = tab
            AppLog.i(TAG) { "attachTab $tabId in pid=${Process.myPid()} (${config?.getString("fingerprint")})" }
            // The first attach can race the host surface and drop the Guest's
            // first frames; mark it so the settle/deadline reconfigures once.
            surfaceRecovery.markNeedsReconfigure(tabId)
            Bundle().apply { putParcelable(KEY_SURFACE_PACKAGE, scvh.surfacePackage) }
        }

        override fun loadPackage(
            tabId: String,
            packageFd: ParcelFileDescriptor?,
            profileJson: String?,
            frontRevision: String?,
            attachmentId: String?,
        ): String? {
            packageFd ?: return "The Guest package descriptor is missing"
            val key = PackageKey(tabId, attachmentId.orEmpty())
            return try {
                val revision = frontRevision?.takeIf { it.isNotEmpty() }
                    ?: error("The Front revision is missing")
                require(!attachmentId.isNullOrEmpty()) { "The renderer attachment ID is missing" }
                val bytes = ParcelFileDescriptor.AutoCloseInputStream(packageFd).use { it.readBytes() }
                val code = extractGuestBundle(bytes, profileJson)
                stagedPackages[key] = StagedPackage(revision, code, profileJson ?: "{}")
                AppLog.i(TAG) { "guest bundle staged for $tabId: ${code.length} chars (pid=${Process.myPid()})" }
                null
            } catch (e: Exception) {
                stagedPackages.remove(key)
                AppLog.e(TAG, e) { "failed to load package for $tabId" }
                e.message ?: "Failed to load the guest package"
            }
        }

        override fun stageSystemPage(
            tabId: String,
            profileJson: String?,
            frontRevision: String?,
            attachmentId: String?,
        ): String? {
            val key = PackageKey(tabId, attachmentId.orEmpty())
            return try {
                val revision = frontRevision?.takeIf { it.isNotEmpty() }
                    ?: error("The Front revision is missing")
                require(!attachmentId.isNullOrEmpty()) { "The renderer attachment ID is missing" }
                val profile = JSONObject(profileJson ?: "{}")
                require(profile.has("systemAppType")) { "The system page type is missing" }
                stagedPackages[key] = StagedPackage(revision, "", profile.toString())
                null
            } catch (e: Exception) {
                stagedPackages.remove(key)
                e.message ?: "Failed to stage the system page"
            }
        }

        override fun commitPackage(tabId: String, attachmentId: String?): String? {
            val key = PackageKey(tabId, attachmentId.orEmpty())
            return commitQueue.commit(key) { attempt -> applyStagedGuest(key, attempt) }
        }

        override fun discardPackage(tabId: String, attachmentId: String?) {
            val key = PackageKey(tabId, attachmentId.orEmpty())
            commitQueue.discard(key)
            stagedPackages.remove(key)
        }

        override fun setViewport(tabId: String, width: Int, height: Int) {
            mainHandler.post {
                val tab = tabs[tabId] ?: return@post
                surfaceRecovery.onViewportChanged(tabId, tab, width, height)
            }
        }

        override fun surfaceRecreated(tabId: String) {
            mainHandler.post { surfaceRecovery.markNeedsReconfigure(tabId) }
        }

        override fun captureTab(tabId: String, maxWidth: Int): ParcelFileDescriptor? =
            runOnMainAndWait {
                val view = tabs[tabId]?.view ?: return@runOnMainAndWait null
                val width = view.width
                val height = view.height
                if (width <= 0 || height <= 0) return@runOnMainAndWait null
                val full = android.graphics.Bitmap.createBitmap(
                    width,
                    height,
                    android.graphics.Bitmap.Config.ARGB_8888,
                )
                view.draw(android.graphics.Canvas(full))
                val scale = minOf(1f, maxWidth.toFloat() / width)
                val thumbnail = if (scale < 1f) {
                    android.graphics.Bitmap.createScaledBitmap(
                        full,
                        (width * scale).toInt().coerceAtLeast(1),
                        (height * scale).toInt().coerceAtLeast(1),
                        true,
                    ).also { full.recycle() }
                } else {
                    full
                }
                val temp = File.createTempFile("tab-snapshot", ".png", cacheDir)
                try {
                    temp.outputStream().use {
                        thumbnail.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
                    }
                    thumbnail.recycle()
                    ParcelFileDescriptor.open(temp, ParcelFileDescriptor.MODE_READ_ONLY)
                        .also { temp.delete() }
                } catch (e: Exception) {
                    temp.delete()
                    throw e
                }
            }

        override fun closeTab(tabId: String) {
            mainHandler.post {
                tabs.remove(tabId)?.let { releaseTabSurface(tabId, it) }
                stagedPackages.keys.removeIf { it.tabId == tabId }
                RendererGuestHolder.remove(tabId)
                AppLog.i(TAG) { "closeTab $tabId (pid=${Process.myPid()})" }
            }
        }

        override fun registerHost(host: IRendererHost?) {
            this@RendererService.host = host
        }

        override fun resolveCapability(requestId: String, success: Boolean, payloadFd: ParcelFileDescriptor?) {
            payloadFd ?: return
            try {
                val payload = CapabilityPayloadIO.read(payloadFd)
                RendererCapabilityDispatcher.resolve(requestId, success, payload)
            } catch (e: Exception) {
                AppLog.e(TAG, e) { "failed to read capability result $requestId" }
            }
        }

        override fun emitGuestEvent(tabId: String, eventName: String, payloadFd: ParcelFileDescriptor?) {
            payloadFd ?: return
            try {
                val payload = CapabilityPayloadIO.read(payloadFd)
                mainHandler.post {
                    if (tabs.containsKey(tabId)) RendererGuestEventEmitter.emit(eventName, payload)
                }
            } catch (e: Exception) {
                AppLog.e(TAG, e) { "failed to deliver guest event $eventName" }
            }
        }
    }

    override fun onCreate() {
        super.onCreate()
        active = this
        RendererCapabilityDispatcher.setTransport { tabId, frontRevision, requestId, moduleId, method, payloadFd ->
            val currentHost = host ?: throw IllegalStateException("The host callback is not registered")
            currentHost.onCapabilityRequest(tabId, frontRevision, requestId, moduleId, method, payloadFd)
        }
    }

    override fun onBind(intent: Intent): IBinder = binder

    override fun onDestroy() {
        if (active === this) active = null
        RendererCapabilityDispatcher.setTransport(null)
        mainHandler.post {
            tabs.forEach { (tabId, tab) -> releaseTabSurface(tabId, tab) }
            RendererGuestMenus.dismissAll()
            tabs.clear()
            stagedPackages.clear()
        }
        super.onDestroy()
    }

    /** Runs on the renderer main thread so React can execute JS cleanup before
     *  the embedded surface and its native resources are released. */
    private fun releaseTabSurface(tabId: String, tab: TabSurface) {
        RendererGuestMenus.unregister(tabId, tab.view)
        tab.view.unmountReactApplication()
        tab.scvh.release()
    }

    /** Consumes the staged package and mounts the replacement. [GuestCommitQueue]
     *  cancels the attempt while it is still starting; [GuestCommitAttempt.claim]
     *  is the mutually exclusive point of no return before the swap, so a Host
     *  timeout or discard that lands meanwhile leaves the previous Guest
     *  mounted, and a claimed swap reports its actual outcome. */
    private fun applyStagedGuest(key: PackageKey, attempt: GuestCommitAttempt): String? {
        val staged = stagedPackages.remove(key)
            ?: return "The staged Guest package is no longer available"
        val tab = tabs[key.tabId]
            ?: return "The Guest renderer tab is no longer available"
        // The starting root reads this candidate by attachment ID; the tab's
        // displayed package keeps serving every other reader until the swap.
        RendererGuestHolder.stageCandidate(key, staged.code, staged.profileJson)
        // Mount the committed Guest in a fresh root view. Unmounting and
        // restarting the same ReactRootView loses the root when the RN
        // context is still initializing, leaving the surface blank. Only
        // the container's child swaps; the SCVH root stays attached.
        val newView = try {
            buildGuestView(tab.view.context, key.tabId, staged.frontRevision, key.attachmentId)
        } catch (t: Throwable) {
            RendererGuestHolder.discardCandidate(key)
            throw t
        }
        if (!attempt.claim()) {
            // The Host gave up on this attachment while the replacement root
            // was starting. Release the candidate and keep the mounted Guest.
            RendererGuestHolder.discardCandidate(key)
            RendererGuestMenus.unregister(key.tabId, newView)
            RendererGuestMenus.register(key.tabId, tab.view)
            runCatching { newView.unmountReactApplication() }
                .onFailure { AppLog.w(TAG, it) { "failed to release abandoned Guest root for ${key.tabId}" } }
            return GuestCommitQueue.EXPIRED_MESSAGE
        }
        // Point of no return: a waiting Host now reports this commit's actual
        // outcome instead of a timeout.
        tab.container.removeAllViews()
        tab.container.addView(
            newView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )
        tab.view.unmountReactApplication()
        tab.view = newView
        RendererGuestHolder.promoteCandidate(key)
        AppLog.i(TAG) { "guest bundle committed for ${key.tabId} (pid=${Process.myPid()})" }
        return null
    }

    /** Starts this process's RN instance on the ActriumGuestHost component.
     *  loadPackage only stages verified code; commitPackage publishes it and
     *  restarts this root at Home's navigation commit boundary. */
    private fun buildGuestView(
        context: Context,
        tabId: String,
        frontRevision: String,
        attachmentId: String?,
    ): ReactRootView {
        val reactRootView = ReactRootView(context)
        // ReactDelegate does this for Activity-hosted roots. A manually created
        // root defaults to Paper; in the app's bridgeless/Fabric runtime that
        // runs JS with a root tag that Paper never registers, so every
        // UIManager.createView fails with "Root node ... doesn't exist".
        reactRootView.setIsFabric(BuildConfig.IS_NEW_ARCHITECTURE_ENABLED)
        startGuestApplication(reactRootView, tabId, frontRevision, attachmentId)
        RendererGuestMenus.register(tabId, reactRootView)
        return reactRootView
    }

    private fun startGuestApplication(
        reactRootView: ReactRootView,
        tabId: String,
        frontRevision: String,
        attachmentId: String?,
    ) {
        val reactInstanceManager = (application as ReactApplication)
            .reactNativeHost.reactInstanceManager
        // There is no Activity in a renderer process to deliver this lifecycle
        // event. RN explicitly supports a null Activity here; without RESUMED,
        // JS executes but Fabric's frame/layout scheduling remains inactive.
        reactInstanceManager.onHostResume(null)
        val initialProps = Bundle().apply {
            putString("tabId", tabId)
            putString("frontRevision", frontRevision)
            // Scopes the JS package pull to this root's candidate until the
            // commit is promoted to the tab's displayed package.
            putString("attachmentId", attachmentId)
        }
        reactRootView.startReactApplication(
            reactInstanceManager,
            GUEST_COMPONENT_NAME,
            initialProps,
        )
    }

    /** Reads guest.bundle.js (or the manifest's entry) out of the verified
     *  .actr zip. Verification already happened in the host; nothing here
     *  trusts the network. */
    private fun extractGuestBundle(bytes: ByteArray, profileJson: String?): String {
        val entryName = profileJson?.let {
            runCatching { JSONObject(it).optString("entry") }.getOrNull()
        }?.takeIf { it.isNotEmpty() } ?: DEFAULT_GUEST_ENTRY
        val temp = File.createTempFile("verified-guest", ".actr", cacheDir)
        try {
            temp.writeBytes(bytes)
            ZipFile(temp).use { zip ->
                val entry = zip.getEntry(entryName)
                    ?: zip.getEntry(DEFAULT_GUEST_ENTRY)
                    ?: throw IllegalArgumentException("$DEFAULT_GUEST_ENTRY not found in the package")
                return zip.getInputStream(entry).bufferedReader().use { it.readText() }
            }
        } finally {
            temp.delete()
        }
    }

    /** Binder calls arrive on a binder thread; SCVH work must happen on the
     *  renderer's main thread. Blocks the caller (host calls off its UI thread). */
    private fun <T> runOnMainAndWait(block: () -> T): T {
        if (Looper.myLooper() == Looper.getMainLooper()) return block()
        val result = AtomicReference<T>()
        val error = AtomicReference<Throwable>()
        val latch = CountDownLatch(1)
        mainHandler.post {
            try {
                result.set(block())
            } catch (t: Throwable) {
                error.set(t)
            } finally {
                latch.countDown()
            }
        }
        check(latch.await(ATTACH_TIMEOUT_SECONDS, TimeUnit.SECONDS)) {
            "Renderer main thread did not answer attachTab in time"
        }
        error.get()?.let { throw it }
        return result.get()
    }

    companion object {
        private const val TAG = "RendererService"
        private const val ATTACH_TIMEOUT_SECONDS = 15L
        private const val GUEST_COMPONENT_NAME = "ActriumGuestHost"
        private const val DEFAULT_GUEST_ENTRY = "guest.bundle.js"
        const val KEY_SURFACE_PACKAGE = "surfacePackage"

        /** The renderer process runs exactly one service instance. */
        @Volatile
        private var active: RendererService? = null

        /** In-process entry point for the Guest Host's settle repaint. The
         *  Guest Host runs in this process, so no binder hop is needed. */
        fun requestSurfaceReconfigure(tabId: String) {
            active?.surfaceRecovery?.requestReconfigure(tabId)
        }
    }
}

/** Manifest slots: one process per class so the pool can address them by Intent. */
class RendererService0 : RendererService()
class RendererService1 : RendererService()
class RendererService2 : RendererService()
class RendererService3 : RendererService()
