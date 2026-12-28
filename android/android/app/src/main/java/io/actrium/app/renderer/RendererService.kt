package io.actrium.app.renderer

import android.app.Dialog
import android.app.Service
import android.content.ComponentCallbacks
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.hardware.display.DisplayManager
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.SystemClock
import android.view.Display
import android.view.Gravity
import android.view.MotionEvent
import android.view.SurfaceControlViewHost
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.view.WindowManager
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
 * Two presentation paths (see [GuestPresentation]):
 *  - API 33+: the tab's view is embedded into the host through
 *    SurfaceControlViewHost: the renderer sets the root view, hands out a
 *    SurfacePackage, and the host attaches it to its SurfaceView.
 *  - below API 33: each displayed tab lives in a window of this process that
 *    belongs to the host Activity and is laid out over the host's content
 *    area. A real window with a DecorView is what lets the IME, the insertion
 *    handles, text selection and the floating text toolbar work there.
 *
 * The root view is a ReactRootView running the ActriumGuestHost component;
 * the verified guest bundle arrives via loadPackage and is served to JS by
 * [RendererGuestModule].
 */
open class RendererService : Service() {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val tabs = ConcurrentHashMap<String, TabSurface>()
    private val stagedPackages = ConcurrentHashMap<PackageKey, StagedPackage>()
    private val committedCandidates = ConcurrentHashMap<PackageKey, CommittedCandidate>()
    private val surfaceRecovery = EmbeddedSurfaceRecovery(
        post = { block -> mainHandler.post { block() } },
        postDelayed = { block, delayMs -> mainHandler.postDelayed({ block() }, delayMs) },
        currentTab = { tabs[it] },
    )

    /** Trailing-edge debounce for tap-triggered presentation; a burst of taps
     *  on one tab presents the last commit instead of a stale one. */
    private val tapPresentation = TapPresentation(
        postDelayed = { call, delayMs -> mainHandler.postDelayed(call, delayMs) },
        removeCallbacks = { call -> mainHandler.removeCallbacks(call) },
        present = { tabId -> surfaceRecovery.forceFrame(tabId) },
    )

    /** A renderer process has no Activity, so RN's Activity-driven
     *  `onConfigurationChanged` never reaches the Appearance module: JS
     *  `useColorScheme()` would stay at the launch scheme, and a Guest's
     *  "Follow System" theme would keep that stale value until relaunch.
     *  Forward system configuration changes to the React instance instead. */
    private val configurationCallbacks = object : ComponentCallbacks {
        override fun onConfigurationChanged(newConfig: Configuration) {
            val reactHost = (application as? ReactApplication)?.reactNativeHost ?: return
            if (!reactHost.hasInstance()) return
            mainHandler.post {
                reactHost.reactInstanceManager.onConfigurationChanged(application, newConfig)
            }
        }

        override fun onLowMemory() = Unit
    }

    @Volatile
    private var host: IRendererHost? = null

    private data class PackageKey(val tabId: String, val attachmentId: String)

    private data class StagedPackage(
        val frontRevision: String,
        val code: String,
        val profileJson: String,
    )

    /** A committed replacement mounted in its own root view, waiting for the
     *  Host to validate the attachment before it becomes visible. */
    private data class CommittedCandidate(
        val view: ReactRootView,
        val frontRevision: String,
        val mountedAtMs: Long,
    )

    private class TabSurface(
        /** Stable content of the tab's window; committed Guests swap in as its
         *  child so the window itself survives a navigation. */
        val container: FrameLayout,
        var view: ReactRootView?,
        override var width: Int,
        override var height: Int,
        var displayedRevision: String?,
        /** Embedded path: the SurfaceControlViewHost that renders the tab into
         *  the host SurfaceView. Null on the Activity-window path. */
        val scvh: SurfaceControlViewHost? = null,
        /** Embedded path: the host SurfaceView's host token, null on the
         *  Activity-window path. */
        val hostToken: IBinder? = null,
        /** The window over the host's content area, present only while shown
         *  on the Activity-window path. */
        var dialog: Dialog? = null,
        /** The host Activity the window belongs to. A recreated host Activity
         *  supplies a new one. */
        var activityToken: IBinder? = null,
        var shown: Boolean = false,
        var left: Int = 0,
        var top: Int = 0,
        /** Embedded path: a real re-configuration is still owed before frames
         *  reach the screen. Set on attach and on surface recreation. */
        override var needsReconfigure: Boolean = false,
        /** Embedded path: a bounded fallback recovery is armed. */
        override var deadlineScheduled: Boolean = false,
        /** Embedded path: monotonic per-recovery marker; stale deadlines are
         *  dropped. Read from the settle path off the main thread. */
        @Volatile
        override var recoveryGeneration: Int = 0,
    ) : ReconfigurableSurface {
        override fun relayout(width: Int, height: Int) {
            scvh?.relayout(width, height)
        }

        override fun requestLayout() {
            view?.requestLayout()
        }
    }

    private val binder = object : IRendererService.Stub() {
        override fun attachTab(
            tabId: String,
            x: Int,
            y: Int,
            width: Int,
            height: Int,
            config: Bundle?,
        ) = runOnMainAndWait {
            config?.getString("frontRevision")?.takeIf { it.isNotEmpty() }
                ?: error("The Front revision is missing")
            val existing = tabs[tabId]
            if (existing != null) RendererGuestMenus.dismiss(tabId)
            if (existing != null) {
                existing.left = x
                existing.top = y
                existing.width = width
                existing.height = height
                if (existing.shown) relayoutTabWindow(existing)
                return@runOnMainAndWait
            }
            // A brand-new tab has no root yet: starting one here would let it
            // pull the committed bundle concurrently with the candidate root.
            val container = GuestSurfaceContainer.create(displayContext())
            tabs[tabId] = TabSurface(
                container = container,
                view = null,
                width = width,
                height = height,
                displayedRevision = null,
                left = x,
                top = y,
            )
            AppLog.i(TAG) { "attachTab $tabId in pid=${Process.myPid()} (${config?.getString("fingerprint")})" }
        }

        override fun attachTabEmbedded(
            tabId: String,
            hostToken: IBinder?,
            width: Int,
            height: Int,
            config: Bundle?,
        ): Bundle = runOnMainAndWait {
            config?.getString("frontRevision")?.takeIf { it.isNotEmpty() }
                ?: error("The Front revision is missing")
            val existing = tabs[tabId]
            if (existing != null) RendererGuestMenus.dismiss(tabId)
            if (existing != null && existing.hostToken == hostToken && existing.scvh != null) {
                existing.width = width
                existing.height = height
                existing.scvh.relayout(width, height)
                return@runOnMainAndWait Bundle().apply {
                    putParcelable(KEY_SURFACE_PACKAGE, existing.scvh.surfacePackage)
                }
            }
            // A recreated host Activity supplies a new input token. Release
            // only the old surface host; detach any displayed Guest from its
            // old container so the same running root moves to the new host.
            // A brand-new tab has no root yet: starting one here would let it
            // pull the committed bundle concurrently with the candidate root.
            val display = getSystemService(DisplayManager::class.java)
                .getDisplay(Display.DEFAULT_DISPLAY)
            val displayContext = createDisplayContext(display)
            val view = existing?.view
            if (view != null) existing?.container?.removeView(view)
            existing?.scvh?.release()
            val container = GuestSurfaceContainer.create(displayContext, view) {
                tapPresentation.request(tabId)
            }
            val scvh = SurfaceControlViewHost(displayContext, display, hostToken)
            // ViewRootImpl installs a SurfaceControlViewHost root only once.
            // Keep this container stable and swap its child on adoption.
            scvh.setView(container, width, height)
            val tab = TabSurface(
                container = container,
                view = view,
                width = width,
                height = height,
                displayedRevision = existing?.displayedRevision,
                scvh = scvh,
                hostToken = hostToken,
            )
            tabs[tabId] = tab
            AppLog.i(TAG) { "attachTabEmbedded $tabId in pid=${Process.myPid()} (${config?.getString("fingerprint")})" }
            // The first attach can race the host surface and drop the Guest's
            // first frames; mark it so the presentation/deadline reconfigures
            // once.
            surfaceRecovery.markNeedsReconfigure(tabId)
            Bundle().apply { putParcelable(KEY_SURFACE_PACKAGE, scvh.surfacePackage) }
        }

        override fun setViewportEmbedded(tabId: String, width: Int, height: Int) {
            mainHandler.post {
                val tab = tabs[tabId] ?: return@post
                surfaceRecovery.onViewportChanged(tabId, tab, width, height)
            }
        }

        override fun surfaceRecreatedEmbedded(tabId: String) {
            mainHandler.post { surfaceRecovery.markNeedsReconfigure(tabId) }
        }

        override fun showTab(
            tabId: String,
            activityToken: IBinder?,
            x: Int,
            y: Int,
            width: Int,
            height: Int,
        ) {
            mainHandler.post {
                val tab = tabs[tabId] ?: return@post
                val token = activityToken ?: return@post
                tab.left = x
                tab.top = y
                tab.width = width
                tab.height = height
                if (tab.shown && tab.activityToken == token) {
                    relayoutTabWindow(tab)
                    return@post
                }
                if (tab.shown) removeTabWindow(tab)
                addTabWindow(tabId, tab, token)
            }
        }

        override fun hideTab(tabId: String) {
            mainHandler.post {
                val tab = tabs[tabId] ?: return@post
                if (tab.shown) removeTabWindow(tab)
            }
        }

        override fun setTabFocusable(tabId: String, focusable: Boolean) {
            mainHandler.post {
                val dialog = tabs[tabId]?.dialog ?: return@post
                dialog.window?.let { window ->
                    if (focusable) {
                        window.clearFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE)
                        // The window may be holding a touch that asked for the
                        // focus back; it can reach the Guest now.
                        (dialog as? TabDialog)?.releaseHeldTouch()
                    } else {
                        window.addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE)
                    }
                }
            }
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

        override fun commitPackage(tabId: String, attachmentId: String?, callback: IRendererCommitCallback?) {
            // Asynchronous: the host must never block on this commit. The
            // reply goes back through [callback] once the renderer main
            // thread has mounted (or rejected) the staged package.
            mainHandler.post {
                val error = commitStagedPackage(tabId, attachmentId)
                // The Host may disconnect before the reply arrives; a failed
                // delivery must never crash the renderer main thread.
                runCatching { callback?.onCommitComplete(error) }
                    .onFailure { AppLog.w(TAG, it) { "failed to deliver commit reply for $tabId" } }
            }
        }

        /** Returns null when the staged package was committed, or the error. */
        private fun commitStagedPackage(tabId: String, attachmentId: String?): String? {
            val key = PackageKey(tabId, attachmentId.orEmpty())
            val staged = stagedPackages.remove(key)
                ?: return "The staged Guest package is no longer available"
            val tab = tabs[tabId]
                ?: return "The Guest renderer tab is no longer available"
            return try {
                RendererGuestHolder.setGuestCode(tabId, staged.frontRevision, staged.code, staged.profileJson)
                sweepStaleCommittedCandidates(tabId)
                // Mount the candidate in its own root so a superseded commit
                // leaves the displayed Guest untouched. The Host adopts the
                // candidate only after it validates the attachment.
                val candidate = buildGuestView(displayContext(), tabId, staged.frontRevision)
                committedCandidates[key] = CommittedCandidate(
                    candidate,
                    staged.frontRevision,
                    SystemClock.elapsedRealtime(),
                )
                retainLiveGuestRevisions(tabId)
                // Guarantee reclamation even if the tab goes idle: the host
                // may already have abandoned this commit (its watchdog), in
                // which case no further activity would ever trigger the
                // sweep, and this root would leak until the tab closes.
                mainHandler.postDelayed(
                    { sweepStaleCommittedCandidates(tabId) },
                    STALE_CANDIDATE_TTL_MS,
                )
                AppLog.i(TAG) { "guest bundle committed for $tabId (pid=${Process.myPid()})" }
                null
            } catch (e: Exception) {
                committedCandidates.remove(key)?.let(::releaseCommittedCandidate)
                retainLiveGuestRevisions(tabId)
                AppLog.e(TAG, e) { "failed to commit package for $tabId" }
                e.message ?: "Failed to commit the guest package"
            }
        }

        override fun adoptCommittedPackage(
            tabId: String,
            attachmentId: String?,
            callback: IRendererAdoptionCallback?,
        ) {
            // The Host keeps the previous owner until this attachment-scoped
            // reply confirms that the candidate is actually displayed.
            mainHandler.post {
                val error = try {
                    sweepStaleCommittedCandidates(tabId)
                    val key = PackageKey(tabId, attachmentId.orEmpty())
                    val candidate = committedCandidates.remove(key)
                        ?: error("The committed Guest candidate is no longer available")
                    val tab = tabs[tabId]
                    if (tab == null) {
                        releaseCommittedCandidate(candidate)
                        "The Guest renderer tab is no longer available"
                    } else {
                        try {
                            val previous = tab.view
                            GuestSurfaceContainer.swap(tab.container, previous, candidate.view)
                            tab.view = candidate.view
                            tab.displayedRevision = candidate.frontRevision
                            // Only the displayed root owns the tab's native
                            // menus. Registering the candidate earlier would
                            // let a discarded refresh displace the still-live
                            // Guest's registration.
                            if (tab.scvh != null) {
                                // Embedded path: menus present through the same
                                // repaint path as Guest frames; the renderer
                                // has no Activity to drive vsync on its own.
                                RendererGuestMenus.register(tabId, candidate.view) {
                                    surfaceRecovery.forceFrame(tabId)
                                }
                                // The adopted Guest's first frames race the
                                // surface exactly like the first attach does,
                                // but the attach-time fallback (3 s) may
                                // already have fired while the commit was still
                                // mounting the candidate. Re-arm here so the
                                // paced presentation — or the new bounded
                                // deadline — reconfigures the surface AFTER the
                                // Guest drew.
                                surfaceRecovery.markNeedsReconfigure(tabId)
                            } else {
                                // Activity-window path: the Guest lives in a real
                                // window with its own ViewRootImpl, so a layout
                                // or overlay change is drawn without an explicit
                                // repaint request.
                                RendererGuestMenus.register(tabId, candidate.view) {
                                    tab.container.requestLayout()
                                }
                            }
                            runCatching { previous?.unmountReactApplication() }
                                .onFailure { AppLog.w(TAG, it) { "failed to unmount replaced view for $tabId" } }
                            AppLog.i(TAG) { "adopted committed guest for $tabId (pid=${Process.myPid()})" }
                            null
                        } catch (e: Exception) {
                            releaseCommittedCandidate(candidate)
                            throw e
                        }
                    }
                } catch (e: Exception) {
                    AppLog.e(TAG, e) { "failed to adopt committed guest for $tabId" }
                    e.message ?: "Failed to adopt the committed guest"
                }
                runCatching { callback?.onAdoptionComplete(error) }
                    .onFailure { AppLog.w(TAG, it) { "failed to deliver adoption reply for $tabId" } }
            }
        }

        override fun discardPackage(tabId: String, attachmentId: String?) {
            val key = PackageKey(tabId, attachmentId.orEmpty())
            stagedPackages.remove(key)
            // A discarded candidate mounted its own root; release it off the
            // binder thread so the unmount runs on the renderer main thread.
            committedCandidates.remove(key)?.let { candidate ->
                mainHandler.post {
                    sweepStaleCommittedCandidates(tabId)
                    releaseCommittedCandidate(candidate)
                }
            }
        }

        override fun setViewport(tabId: String, x: Int, y: Int, width: Int, height: Int) {
            mainHandler.post {
                val tab = tabs[tabId] ?: return@post
                tab.left = x
                tab.top = y
                tab.width = width
                tab.height = height
                if (tab.shown) relayoutTabWindow(tab)
            }
        }

        override fun surfaceRecreated(tabId: String, hostToken: IBinder?, x: Int, y: Int, width: Int, height: Int) {
            // Same work as showing: re-add the window under the new parent.
            showTab(tabId, hostToken, x, y, width, height)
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
            mainHandler.post { closeTabOnMain(tabId) }
        }

        override fun invalidateTab(tabId: String) = runOnMainAndWait {
            closeTabOnMain(tabId)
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

        override fun emitGuestEvent(
            tabId: String,
            frontRevision: String?,
            eventName: String,
            payloadFd: ParcelFileDescriptor?,
        ) {
            payloadFd ?: return
            try {
                val payload = CapabilityPayloadIO.read(payloadFd)
                mainHandler.post {
                    if (tabs.containsKey(tabId)) {
                        RendererGuestEventEmitter.emit(eventName, frontRevision.orEmpty(), payload)
                    }
                }
            } catch (e: Exception) {
                AppLog.e(TAG, e) { "failed to deliver guest event $eventName" }
            }
        }
    }

    /** Removes every root and package for a tab on the renderer main thread. */
    private fun closeTabOnMain(tabId: String) {
        sweepStaleCommittedCandidates(tabId)
        tabs.remove(tabId)?.let { releaseTabSurface(tabId, it) }
        stagedPackages.keys.removeIf { it.tabId == tabId }
        committedCandidates.entries.removeIf { (key, candidate) ->
            if (key.tabId == tabId) {
                releaseCommittedCandidate(candidate)
                true
            } else {
                false
            }
        }
        RendererGuestHolder.remove(tabId)
        AppLog.i(TAG) { "closeTab $tabId (pid=${Process.myPid()})" }
    }

    override fun onCreate() {
        super.onCreate()
        active = this
        application.registerComponentCallbacks(configurationCallbacks)
        RendererCapabilityDispatcher.setTransport { tabId, frontRevision, requestId, moduleId, method, payloadFd ->
            val currentHost = host ?: throw IllegalStateException("The host callback is not registered")
            currentHost.onCapabilityRequest(tabId, frontRevision, requestId, moduleId, method, payloadFd)
        }
    }

    override fun onBind(intent: Intent): IBinder = binder

    override fun onDestroy() {
        if (active === this) active = null
        application.unregisterComponentCallbacks(configurationCallbacks)
        RendererCapabilityDispatcher.setTransport(null)
        mainHandler.post {
            tabs.forEach { (tabId, tab) -> releaseTabSurface(tabId, tab) }
            RendererGuestMenus.dismissAll()
            tabs.clear()
            stagedPackages.clear()
            committedCandidates.values.forEach(::releaseCommittedCandidate)
            committedCandidates.clear()
        }
        super.onDestroy()
    }

    private fun displayContext(): Context {
        val display = getSystemService(DisplayManager::class.java)
            .getDisplay(Display.DEFAULT_DISPLAY)
        return createDisplayContext(display)
    }

    /** Runs on the renderer main thread so React can execute JS cleanup before
     *  the window and its native resources are released. */
    private fun releaseTabSurface(tabId: String, tab: TabSurface) {
        if (tab.shown) removeTabWindow(tab)
        tapPresentation.release(tabId)
        tab.view?.let { view ->
            RendererGuestMenus.unregister(tabId, view)
            view.unmountReactApplication()
        }
        tab.scvh?.release()
    }

    /** Adds the tab's window as a window of the host Activity, positioned
     *  over the host's content area. A Dialog supplies the real DecorView the
     *  platform needs for the floating text toolbar. Renderer main thread
     *  only. */
    private fun addTabWindow(tabId: String, tab: TabSurface, activityToken: IBinder) {
        val dialog = TabDialog(tabId, displayContext(), activityToken) { host }
        dialog.setContentView(
            tab.container,
            ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT),
        )
        applyTabWindowLayout(dialog, tab)
        dialog.show()
        tab.dialog = dialog
        tab.activityToken = activityToken
        tab.shown = true
    }

    /** Takes the tab's window down. The Guest's container is detached from
     *  the dialog first: the dialog only borrows it, and the next window
     *  needs to add it again. Renderer main thread only. */
    private fun removeTabWindow(tab: TabSurface) {
        tab.shown = false
        tab.activityToken = null
        tab.dialog?.let { dialog ->
            (dialog as? TabDialog)?.clearHeldTouch()
            runCatching { dialog.dismiss() }
                .onFailure { AppLog.w(TAG, it) { "failed to remove renderer window" } }
            // dismiss() only takes the dialog's own decor view out of the
            // window manager; the container is still the dialog's content.
            (tab.container.parent as? ViewGroup)?.removeView(tab.container)
        }
        tab.dialog = null
    }

    private fun relayoutTabWindow(tab: TabSurface) {
        tab.dialog?.let { applyTabWindowLayout(it, tab) }
    }

    /** Forces the tab's window through a real relayout: steps the height
     *  down by one pixel and back, the window-path analogue of the embedded
     *  relayout dance. The restore waits for the shrunk traversal to commit;
     *  applying both sizes back to back would coalesce into a no-op. */
    private fun danceTabWindow(tab: TabSurface) {
        val window = tab.dialog?.window ?: return
        val width = tab.width
        val height = tab.height
        if (width <= 0 || height <= 1) return
        window.setLayout(width, height - 1)
        mainHandler.postDelayed({
            if (tabs.values.contains(tab) && tab.width == width && tab.height == height) {
                window.setLayout(width, height)
            }
        }, 100L)
    }

    /** Positions the tab's window over the host's content area, in the host
     *  window's coordinates. Renderer main thread only. */
    private fun applyTabWindowLayout(dialog: Dialog, tab: TabSurface) {
        dialog.window?.let { window ->
            // Every field changes in one attributes object: setLayout() and
            // setGravity() each dispatch on their own, so a later x/y change
            // would otherwise wait for another layout pass to reach the
            // window manager.
            val params = window.attributes
            params.gravity = Gravity.TOP or Gravity.START
            params.width = tab.width
            params.height = tab.height
            params.x = tab.left
            params.y = tab.top
            window.attributes = params
        }
    }

    /** A frameless window of the host Activity: it is the guest's content
     *  area and nothing else. The host keeps navigation (Back) and everything
     *  outside the content area, so this window adds no dim, animation or
     *  chrome of its own.
     *
     *  [activityToken] makes the window the host Activity's own. A Dialog in
     *  an Activity gets that token from its Context; this process has no
     *  Activity, so the host passes the token and it goes into the window's
     *  layout directly. Only a window of the Activity has a window type
     *  outside the sub-window range, which is what keeps the platform's text
     *  handles enabled. */
    private class TabDialog(
        private val tabId: String,
        context: Context,
        activityToken: IBinder,
        private val host: () -> IRendererHost?,
    ) : Dialog(context) {
        init {
            requestWindowFeature(Window.FEATURE_NO_TITLE)
            window?.let { window ->
                window.setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
                window.clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND)
                // The host positions this window in its own full-screen
                // coordinates. Without this flag an Activity window is placed
                // relative to the area below the status bar, which would push
                // the guest down by the status bar's height.
                window.addFlags(WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN)
                // An Activity window is touch-modal by default: it would also
                // swallow every touch outside its bounds, which here belongs to
                // the host's toolbar and address bar. Let those reach the host.
                window.addFlags(WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL)
                // The host resizes its content for the IME and forwards the new
                // bounds, so the window itself must not move for the IME on
                // top of that.
                window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
                @Suppress("DEPRECATION")
                window.setWindowAnimations(0)
                window.attributes.apply {
                    type = WindowManager.LayoutParams.TYPE_APPLICATION
                    token = activityToken
                }
            }
            setCancelable(false)
            setCanceledOnTouchOutside(false)
        }

        override fun onBackPressed() {
            // Back belongs to the host, which owns navigation and history.
            // This window holds the window focus while a Guest is displayed,
            // so the system delivers Back here instead of to the host.
            host()?.let { runCatching { it.onGuestWindowBack(tabId) } }
        }

        /** The touch that asked for the focus back, kept from ACTION_DOWN to
         *  ACTION_UP while this window is kept from taking focus. */
        private var heldTouch: MutableList<MotionEvent>? = null

        /** This window can take focus again: hand over the touch that asked
         *  for it, so that the same tap also reaches the Guest. */
        fun releaseHeldTouch() {
            val pending = heldTouch ?: return
            heldTouch = null
            pending.forEach { event ->
                try {
                    super.dispatchTouchEvent(event)
                } finally {
                    event.recycle()
                }
            }
        }

        /** Drops a held touch whose focus hand-back never arrived (the
         *  window is being removed). */
        fun clearHeldTouch() {
            heldTouch?.forEach { it.recycle() }
            heldTouch = null
        }

        override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
            if (window?.attributes?.flags?.let { it and WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE != 0 } != true) {
                return super.dispatchTouchEvent(ev)
            }
            // This window is kept from taking focus (the host is editing its
            // address bar). A touch can do nothing for the Guest yet: it
            // would neither focus a field nor bring up the keyboard. Hold the
            // touch and ask the host for the focus back; the host answers by
            // making this window focusable again, and the touch is then
            // handed over in full, so one tap is enough.
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    heldTouch = mutableListOf(MotionEvent.obtain(ev))
                    host()?.let { runCatching { it.onGuestWindowTouched(tabId) } }
                }
                MotionEvent.ACTION_CANCEL -> {
                    heldTouch?.forEach { it.recycle() }
                    heldTouch = null
                }
                else -> heldTouch?.add(MotionEvent.obtain(ev))
            }
            return true
        }
    }

    /** Releases a candidate root whose content never became visible. Runs on
     *  the renderer main thread, where React expects lifecycle events. */
    private fun releaseCommittedCandidate(candidate: CommittedCandidate) {
        runCatching { candidate.view.unmountReactApplication() }
            .onFailure { AppLog.w(TAG, it) { "failed to release committed candidate" } }
    }

    /** Retains only the displayed revision and revisions held by live
     *  candidates. Also runs after a failed commit so repeated retries cannot
     *  accumulate unreachable bundle strings in the revision-keyed holder. */
    private fun retainLiveGuestRevisions(tabId: String) {
        val liveRevisions = committedCandidates
            .filter { it.key.tabId == tabId }
            .map { it.value.frontRevision }
        RendererGuestHolder.removeRevisionsExcept(
            tabId,
            liveRevisions + listOfNotNull(tabs[tabId]?.displayedRevision),
        )
    }

    /** Reclaims candidates the Host can never adopt anymore. The Host
     *  abandons a commit after its own watchdog ([HOST_COMMIT_TIMEOUT_SECONDS]
     *  plus scheduling margin); a candidate still unadopted past that is
     *  orphaned (e.g. the Host's failure raced this process's slow mount and
     *  its discard found nothing to remove), so its root is leaked unless the
     *  tab sees further activity. Runs on the renderer main thread. */
    private fun sweepStaleCommittedCandidates(tabId: String) {
        val now = SystemClock.elapsedRealtime()
        committedCandidates.entries.removeIf { (key, candidate) ->
            if (key.tabId == tabId && now - candidate.mountedAtMs >= STALE_CANDIDATE_TTL_MS) {
                AppLog.w(TAG) { "releasing stale committed candidate for $tabId (${candidate.frontRevision})" }
                releaseCommittedCandidate(candidate)
                true
            } else {
                false
            }
        }
    }

    /** Starts this process's RN instance on the ActriumGuestHost component.
     *  loadPackage only stages verified code; commitPackage publishes it and
     *  restarts this root at Home's navigation commit boundary. */
    private fun buildGuestView(context: Context, tabId: String, frontRevision: String): ReactRootView {
        val reactRootView = ReactRootView(context)
        // ReactDelegate does this for Activity-hosted roots. A manually created
        // root defaults to Paper; in the app's bridgeless/Fabric runtime that
        // runs JS with a root tag that Paper never registers, so every
        // UIManager.createView fails with "Root node ... doesn't exist".
        reactRootView.setIsFabric(BuildConfig.IS_NEW_ARCHITECTURE_ENABLED)
        try {
            startGuestApplication(reactRootView, tabId, frontRevision)
            return reactRootView
        } catch (e: Exception) {
            runCatching { reactRootView.unmountReactApplication() }
            throw e
        }
    }

    private fun startGuestApplication(reactRootView: ReactRootView, tabId: String, frontRevision: String) {
        val reactInstanceManager = (application as ReactApplication)
            .reactNativeHost.reactInstanceManager
        // There is no Activity in a renderer process to deliver this lifecycle
        // event. RN explicitly supports a null Activity here; without RESUMED,
        // JS executes but Fabric's frame/layout scheduling remains inactive.
        reactInstanceManager.onHostResume(null)
        val initialProps = Bundle().apply {
            putString("tabId", tabId)
            putString("frontRevision", frontRevision)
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

        /** Host-side commit watchdog (RendererProcessPool) plus a generous
         *  margin: a merely stalled host main thread must not lose its
         *  candidate to the sweep before the adopt call arrives. See
         *  [sweepStaleCommittedCandidates]. */
        private const val HOST_COMMIT_TIMEOUT_SECONDS = 20L
        private const val STALE_CANDIDATE_TTL_MS = (HOST_COMMIT_TIMEOUT_SECONDS + 280L) * 1000L
        const val KEY_SURFACE_PACKAGE = "surfacePackage"

        /** The renderer process runs exactly one service instance. */
        @Volatile
        private var active: RendererService? = null

        /** In-process entry point for the Guest Host's paced presentation
         *  request. The Guest Host runs in this process, so no binder hop is
         *  needed.
         *
         *  Embedded path: recovers the embedded surface when the host recreated
         *  it, and — because the renderer process has no Activity driving
         *  vsync — forces the pending Guest frame to present when a Fabric
         *  commit would otherwise sit unpresented until the next input.
         *
         *  Activity-window path: lays out and redraws the tab's window so a
         *  commit that mounted after the window was shown reaches the screen
         *  without waiting for the user's next touch. */
        fun requestSurfaceReconfigure(tabId: String) {
            val service = active ?: return
            service.mainHandler.post {
                val tab = service.tabs[tabId] ?: return@post
                if (tab.scvh != null) {
                    if (tab.needsReconfigure) {
                        service.surfaceRecovery.requestReconfigure(tabId)
                    } else {
                        service.surfaceRecovery.forceFrame(tabId)
                    }
                } else {
                    // The renderer process has no Activity driving vsync, so a
                    // Fabric commit can mount without a frame ever presenting
                    // until the next input event. Step the window size down and
                    // back to force a real traversal, like the embedded path.
                    tab.view?.requestLayout()
                    tab.container.requestLayout()
                    tab.container.invalidate()
                    service.danceTabWindow(tab)
                }
            }
        }
    }
}

/** Manifest slots: one process per class so the pool can address them by Intent. */
class RendererService0 : RendererService()
class RendererService1 : RendererService()
class RendererService2 : RendererService()
class RendererService3 : RendererService()
