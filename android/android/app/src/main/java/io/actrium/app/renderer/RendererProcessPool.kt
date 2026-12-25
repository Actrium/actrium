package io.actrium.app.renderer

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.graphics.Rect
import android.view.SurfaceControlViewHost
import android.view.SurfaceView
import android.view.View
import androidx.core.os.BundleCompat
import io.actrium.app.core.log.AppLog
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Host-side renderer process pool, mirroring the macOS RendererProcessPool:
 *
 *  - a tab is assigned to a process by fingerprint (publisher domain);
 *    tabs of the same fingerprint share a process, different fingerprints
 *    are process-isolated;
 *  - fixed slots (`:renderer0..3`); a free slot is used first, otherwise an
 *    idle slot (no tabs) is evicted;
 *  - process death is surfaced through the ServiceConnection and reported to
 *    [onRendererExited] so the shell can reload or explain it.
 */
data class RendererTabAttachment(
    val tabId: String,
    val frontRevision: String,
    val attachmentId: String,
)

enum class RendererAttachResult {
    ATTACHED,
    SUPERSEDED,
    FAILED,
    /** The renderer state was uncertain, so the tab surface was invalidated. */
    INVALIDATED,
}

/** How a renderer process stopped serving its tabs. */
enum class RendererExitKind {
    /** The OS reclaimed a cached process (LMKD, MIUI memory service). The
     *  live guest state is lost, but the renderer did not fail; the shell
     *  should reload the tab silently instead of showing a crash. */
    RECLAIMED,

    /** The process crashed, ANR'd, or failed to start. Surface the failure. */
    CRASHED,
}

class RendererProcessPool(
    private val context: Context,
    private val onRendererExited: (
        fingerprint: String,
        attachments: Set<RendererTabAttachment>,
        kind: RendererExitKind,
    ) -> Unit,
    private val capabilityHandler: KeelCapabilityHandler,
    private val onTabClosed: (tabId: String) -> Unit = {},
    private val onTabInvalidated: (owner: RendererTabAttachment) -> Unit = {},
) {

    private val appContext = context.applicationContext
    private val executor = Executors.newSingleThreadExecutor()
    /** Dedicated lane for the only blocking binder call (captureTab): a
     *  wedged renderer main thread must never freeze the pool executor, or
     *  every attach/close/viewport behind it would stall. A stuck capture
     *  only occupies this sacrificial thread. */
    private val snapshotExecutor = Executors.newSingleThreadExecutor()
    /** Fails renderer commits that never answer (e.g. the process died) so
     *  a silent renderer cannot leave an attach hanging forever. */
    private val commitTimeoutExecutor = ScheduledThreadPoolExecutor(1)
    private val mainHandler = Handler(Looper.getMainLooper())
    private val closed = AtomicBoolean(false)

    /** The host area each displayed tab's renderer window covers, with the
     *  token its window was added under. Main thread only. Activity-window
     *  path only. */
    private class DisplayHost(val hostView: View, val token: IBinder?)

    private val displayHostViews = mutableMapOf<String, DisplayHost>()

    /** Notified on the main thread when the user touches a tab's window. */
    private val guestWindowTouchedListeners = mutableListOf<(String) -> Unit>()

    /** Registers a listener for touches on the tabs' windows. The listener
     *  runs on the main thread with the touched tab's ID. */
    fun addGuestWindowTouchedListener(listener: (String) -> Unit) {
        guestWindowTouchedListeners.add(listener)
    }

    /** Notified on the main thread when Back is pressed while a tab's window
     *  holds the window focus. */
    private val guestWindowBackListeners = mutableListOf<(String) -> Unit>()

    /** Registers a listener for Back pressed while one of the tabs' windows
     *  holds the focus. The listener runs on the main thread with that tab's ID. */
    fun addGuestWindowBackListener(listener: (String) -> Unit) {
        guestWindowBackListeners.add(listener)
    }

    private class PendingAttachment(
        val tabId: String,
        val frontRevision: String,
        val profileJson: String?,
        val packageBytes: ByteArray?,
    )

    private class PendingAdoption(
        val tabId: String,
        val cancel: () -> Unit,
        val terminate: (message: String, rendererDied: Boolean) -> Unit,
    )

    private class Slot(val serviceClass: Class<out RendererService>) {
        @Volatile
        var service: IRendererService? = null
        var connection: ServiceConnection? = null

        @Volatile
        var fingerprint: String? = null
        /** Wall-clock mark of the current binding, used to match this slot's
         *  exit record in ActivityManager history. */
        @Volatile
        var boundAtWallClockMs: Long = 0L
        /** Manifest-declared process name, resolved once from PackageManager. */
        @Volatile
        var processName: String? = null
        val tabIds = ConcurrentHashMap.newKeySet<String>()
        val tabProfiles = ConcurrentHashMap<String, String>()
        val tabPackages = ConcurrentHashMap<String, ByteArray>()
        val tabRevisions = ConcurrentHashMap<String, String>()
        val tabAttachments = ConcurrentHashMap<String, String>()
        val pendingAttachments = ConcurrentHashMap<String, PendingAttachment>()
        val pendingAdoptions = ConcurrentHashMap<String, PendingAdoption>()
        val adoptionPublicationTrackers = mutableMapOf<String, AdoptionPublicationTracker>()
    }

    private data class PreviousTabState(
        val slot: Slot,
        val profileJson: String?,
        val packageBytes: ByteArray?,
        val frontRevision: String,
        val attachmentId: String,
    )

    private val slots = listOf(
        Slot(RendererService0::class.java),
        Slot(RendererService1::class.java),
        Slot(RendererService2::class.java),
        Slot(RendererService3::class.java),
    )

    /**
     * Attaches [tabId] to its fingerprint's process, feeds the verified
     * package, then has the renderer present the Guest: in an embedded
     * SurfacePackage on [hostView] (API 33+), or in a window laid out over
     * [hostView] on older versions (see [GuestPresentation]). Blocking work
     * happens on the pool executor; hostView is read on the main thread after
     * [shouldEmbed] confirms the selection is current.
     *
     * With [reuseLoaded] the feed is skipped when the slot still holds this
     * tab's package — the renderer keeps the guest's live state, so switching
     * back to a tab restores it instantly instead of reloading.
     */
    fun attach(
        tabId: String,
        fingerprint: String,
        hostView: View,
        activityToken: IBinder? = null,
        packageBytes: ByteArray? = null,
        profileJson: String,
        frontRevision: String,
        attachmentId: String,
        reuseLoaded: Boolean = false,
        isSystemPage: Boolean = false,
        shouldEmbed: () -> Boolean = { true },
        beforeCommit: () -> Unit = {},
        afterPublication: () -> Unit = {},
        afterCommit: () -> Unit = {},
        onComplete: (result: RendererAttachResult, errorMessage: String?) -> Unit = { _, _ -> },
    ) {
        val accepted = execute {
            val previous = slots.firstOrNull { tabId in it.tabIds }?.let { slot ->
                slot.tabRevisions[tabId]?.let { revision ->
                    slot.tabAttachments[tabId]?.let { attachment ->
                        PreviousTabState(
                            slot,
                            slot.tabProfiles[tabId],
                            slot.tabPackages[tabId],
                            revision,
                            attachment,
                        )
                    }
                }
            }
            try {
                // The check runs on the pool executor, so the slot maps are
                // stable while deciding whether a re-feed is needed.
                val alreadyLoaded = reuseLoaded &&
                    slots.any {
                        tabId in it.tabIds && it.tabPackages.containsKey(tabId) &&
                            it.tabRevisions[tabId] == frontRevision
                    }
                val slot = acquireSlot(tabId, fingerprint)
                val pendingAttachment = PendingAttachment(tabId, frontRevision, profileJson, packageBytes)
                slot.pendingAttachments[attachmentId] = pendingAttachment
                val service = slot.service ?: error("renderer slot unavailable")
                val config = Bundle().apply {
                    putString("fingerprint", fingerprint)
                    putString("frontRevision", frontRevision)
                }
                val embeddedSurfaceView = if (GuestPresentation.useEmbeddedSurface) hostView as? SurfaceView else null
                val surfacePackage: SurfaceControlViewHost.SurfacePackage? = if (embeddedSurfaceView != null) {
                    val width = embeddedSurfaceView.width.takeIf { it > 0 }
                        ?: embeddedSurfaceView.holder.surfaceFrame.width()
                    val height = embeddedSurfaceView.height.takeIf { it > 0 }
                        ?: embeddedSurfaceView.holder.surfaceFrame.height()
                    val result = service.attachTabEmbedded(
                        tabId,
                        embeddedSurfaceView.hostToken,
                        width,
                        height,
                        config,
                    )
                    BundleCompat.getParcelable(
                        result,
                        RendererService.KEY_SURFACE_PACKAGE,
                        SurfaceControlViewHost.SurfacePackage::class.java,
                    ) ?: error("renderer returned no SurfacePackage")
                } else {
                    // The content-area placement is read on the main thread:
                    // the placeholder is attached to the window by then.
                    var placement = Rect()
                    val attachLatch = CountDownLatch(1)
                    mainHandler.post {
                        placement = onScreenRect(hostView)
                        attachLatch.countDown()
                    }
                    check(attachLatch.await(5, TimeUnit.SECONDS)) { "host view placement unavailable" }
                    service.attachTab(
                        tabId,
                        placement.left,
                        placement.top,
                        placement.width(),
                        placement.height(),
                        config,
                    )
                    null
                }
                val packageReplaced = (packageBytes != null || isSystemPage) && !alreadyLoaded
                if (packageReplaced) {
                    val stageError = if (isSystemPage) {
                        service.stageSystemPage(tabId, profileJson, frontRevision, attachmentId)
                    } else {
                        feedPackage(service, tabId, packageBytes!!, profileJson, frontRevision, attachmentId)
                    }
                    stageError?.let { message -> error(message) }
                }

                var adoptionSequence: Long? = null

                // Final publication happens only after a required adoption has
                // been acknowledged. Until then the previous revision remains
                // the slot owner and its sessions stay active.
                val publishAttachment: (adoptionError: String?) -> Unit = publishAttachment@{ adoptionError ->
                    val cacheOnlyUncertain = !packageReplaced && synchronized(slot) {
                        slot.service === service && tabId in slot.tabIds &&
                            slot.pendingAttachments[attachmentId] === pendingAttachment &&
                            slot.adoptionPublicationTrackers[tabId]
                                ?.shouldInvalidateFailedAttachment() == true
                    }
                    if (cacheOnlyUncertain) {
                        // A cache-only attach never changes the renderer root,
                        // so it cannot resolve an earlier uncertain swap. Let
                        // a later acknowledged adoption decide the outcome.
                        rejectAttachment(
                            slot,
                            service,
                            pendingAttachment,
                            attachmentId,
                            previous,
                            "The Guest renderer state is uncertain",
                            onComplete,
                        )
                        return@publishAttachment
                    }
                    if (adoptionError != null) {
                        rejectAttachment(
                            slot,
                            service,
                            pendingAttachment,
                            attachmentId,
                            previous,
                            adoptionError,
                            onComplete,
                            failure = true,
                        )
                        return@publishAttachment
                    }
                    // A stale completion must never replace a newer one: the
                    // attempt may have been released, the tab closed, or the
                    // slot rebound after a process death. This is only a fast
                    // path — the main-thread block re-checks under the slot
                    // lock, which is what invalidation serializes on.
                    val stillCurrent = slot.service === service && tabId in slot.tabIds &&
                        slot.pendingAttachments.containsKey(attachmentId)
                    mainHandler.post {
                        synchronized(slot) {
                            val publishable = stillCurrent &&
                                slot.service === service && tabId in slot.tabIds &&
                                slot.pendingAttachments.containsKey(attachmentId)
                            val candidateAdopted = packageReplaced && adoptionError == null
                            val staleAdoption = candidateAdopted && adoptionSequence?.let { sequence ->
                                slot.adoptionPublicationTrackers[tabId]?.shouldPublish(sequence) == false
                            } == true
                            if (staleAdoption) {
                                // A newer or uncertain adoption owns the root.
                                // Reject this reply without confirming it; the
                                // executor also handles the last-pending exit.
                                execute {
                                    rejectAttachment(
                                        slot,
                                        service,
                                        pendingAttachment,
                                        attachmentId,
                                        previous,
                                        "The Guest renderer state is uncertain",
                                        onComplete,
                                    )
                                }
                                return@post
                            }
                            val cachePublishable = packageReplaced || (
                                previous != null && previous.slot === slot &&
                                    previous.frontRevision == frontRevision &&
                                    slot.tabRevisions[tabId] == frontRevision &&
                                    slot.tabAttachments[tabId] == previous.attachmentId &&
                                    slot.pendingAttachments.values.none {
                                        it.tabId == tabId && it !== pendingAttachment
                                    } &&
                                    slot.pendingAdoptions.values.none { it.tabId == tabId } &&
                                    slot.adoptionPublicationTrackers[tabId]
                                        ?.shouldInvalidateFailedAttachment() != true
                                )
                            if (!cachePublishable) {
                                // The initial cache check is only a fast path.
                                // Revalidate the exact owner and all pending
                                // adoptions at the locked publication boundary.
                                execute {
                                    rejectAttachment(
                                        slot,
                                        service,
                                        pendingAttachment,
                                        attachmentId,
                                        previous,
                                        "The Guest renderer state is uncertain",
                                        onComplete,
                                    )
                                }
                                return@post
                            }
                            if (!publishable || (!candidateAdopted && !shouldEmbed())) {
                                if (!publishable && slot.service !== service) {
                                    // The renderer confirmed the swap, then
                                    // disconnected before the Host published
                                    // it. Nothing alive owns the surface, so
                                    // this must finish as a failure rather
                                    // than a supersession; Home would
                                    // otherwise restore a dead previous owner.
                                    execute {
                                        rejectAttachment(
                                            slot,
                                            service,
                                            pendingAttachment,
                                            attachmentId,
                                            previous,
                                            "The renderer disconnected after adopting the Guest",
                                            onComplete,
                                            failure = true,
                                        )
                                    }
                                } else {
                                    restoreSupersededAttachment(tabId, frontRevision, attachmentId, previous) {
                                        onComplete(RendererAttachResult.SUPERSEDED, null)
                                    }
                                }
                                return@post
                            }
                            try {
                                slot.tabProfiles[tabId] = profileJson
                                slot.tabRevisions[tabId] = frontRevision
                                slot.tabAttachments[tabId] = attachmentId
                                if (packageBytes != null) slot.tabPackages[tabId] = packageBytes
                                beforeCommit()
                                // Adoption is the point of no return: the old
                                // root is already unmounted. If a newer
                                // navigation arrived while the reply was in
                                // flight, keep this revision as the owner but
                                // let that newer navigation own the embedding.
                                if (shouldEmbed()) {
                                    if (embeddedSurfaceView != null) {
                                        embeddedSurfaceView.setChildSurfacePackage(
                                            surfacePackage ?: error("renderer returned no SurfacePackage"),
                                        )
                                    } else {
                                        // The renderer's window appears above
                                        // the host only once its placement is
                                        // known.
                                        showRendererWindow(service, tabId, hostView, activityToken)
                                    }
                                    afterCommit()
                                }
                                // An in-place adoption can replace the root
                                // inside an already embedded surface without
                                // running afterCommit. Advance that surface's
                                // owner and any pending fallback regardless.
                                afterPublication()
                                slot.pendingAttachments.remove(attachmentId)
                                adoptionSequence?.let { sequence ->
                                    slot.adoptionPublicationTrackers[tabId]?.markPublished(sequence)
                                }
                                AppLog.i(TAG) { "published tab $tabId ($fingerprint) after renderer adoption" }
                                onComplete(RendererAttachResult.ATTACHED, null)
                            } catch (e: Exception) {
                                AppLog.e(TAG, e) { "failed to commit tab $tabId ($fingerprint)" }
                                val message = e.message ?: "The Guest could not be committed"
                                restoreSupersededAttachment(tabId, frontRevision, attachmentId, previous) {
                                    onComplete(RendererAttachResult.FAILED, message)
                                }
                            }
                        }
                    }
                }

                // The commit has mounted a separate candidate. Validate the
                // attachment again, then ask the renderer to display it. A
                // oneway binder return only proves that adoption was queued;
                // publishAttachment runs after the attachment-scoped reply.
                val requestAdoption: (commitError: String?) -> Unit = { commitError ->
                    if (commitError != null) {
                        publishAttachment(commitError)
                    } else {
                        val stillCurrent = slot.service === service && tabId in slot.tabIds &&
                            slot.pendingAttachments.containsKey(attachmentId)
                        mainHandler.post {
                            synchronized(slot) {
                                val publishable = stillCurrent &&
                                    slot.service === service && tabId in slot.tabIds &&
                                    slot.pendingAttachments.containsKey(attachmentId)
                                if (!publishable || !shouldEmbed()) {
                                    // A renderer that exits after its commit
                                    // reply, before the adoption request, has
                                    // taken the surface with it: report the
                                    // open as failed instead of superseded.
                                    val rendererGone = !publishable && slot.service !== service
                                    execute {
                                        rejectAttachment(
                                            slot,
                                            service,
                                            pendingAttachment,
                                            attachmentId,
                                            previous,
                                            if (rendererGone) {
                                                "The renderer disconnected before the Guest adoption"
                                            } else {
                                                "The Guest renderer state is uncertain"
                                            },
                                            onComplete,
                                            failure = rendererGone,
                                        )
                                    }
                                    return@post
                                }
                                val adoptionCompleted = AtomicBoolean(false)
                                var adoptionWatchdog: java.util.concurrent.ScheduledFuture<*>? = null
                                var adoptionFinalizer: java.util.concurrent.ScheduledFuture<*>? = null
                                val sequence = slot.adoptionPublicationTrackers
                                    .getOrPut(tabId) { AdoptionPublicationTracker() }
                                    .next()
                                adoptionSequence = sequence
                                val cancelAdoption = {
                                    if (adoptionCompleted.compareAndSet(false, true)) {
                                        adoptionWatchdog?.cancel(false)
                                        adoptionFinalizer?.cancel(false)
                                        slot.pendingAdoptions.remove(attachmentId)
                                        mainHandler.post {
                                            onComplete(RendererAttachResult.SUPERSEDED, null)
                                        }
                                    }
                                }
                                val terminateAdoption: (String, Boolean) -> Unit = { message, rendererDied ->
                                    if (adoptionCompleted.compareAndSet(false, true)) {
                                        adoptionWatchdog?.cancel(false)
                                        adoptionFinalizer?.cancel(false)
                                        slot.pendingAdoptions.remove(attachmentId)
                                        val (stale, current) = synchronized(slot) {
                                            val tracker = slot.adoptionPublicationTrackers[tabId]
                                            val stale = tracker?.shouldPublish(sequence) == false
                                            val hasOtherPending = slot.pendingAttachments.values.any {
                                                it.tabId == tabId && it !== pendingAttachment
                                            }
                                            // A close and reopen may reuse the
                                            // renderer and restart sequences.
                                            // Only the exact, sole remaining
                                            // attachment may invalidate that
                                            // tab instance. A newer pending
                                            // navigation owns the outcome and
                                            // must not be killed by this timer.
                                            val sameInstance = slot.service === service &&
                                                tabId in slot.tabIds &&
                                                isCurrentAdoptionAttachment(
                                                    pendingAttachment,
                                                    slot.pendingAttachments[attachmentId],
                                                )
                                            if (!stale && sameInstance && hasOtherPending && !rendererDied) {
                                                // The renderer may already show
                                                // this root. Preserve that
                                                // uncertainty until the later
                                                // attachment succeeds or fails.
                                                tracker?.markAdoptionUncertain(sequence)
                                            }
                                            Pair(stale, sameInstance && !hasOtherPending)
                                        }
                                        if (stale || (!current && !rendererDied)) {
                                            // A newer adoption or tab instance
                                            // owns the renderer; the old timer
                                            // must not invalidate its surface.
                                            slot.pendingAttachments.remove(attachmentId)
                                            mainHandler.post {
                                                onComplete(RendererAttachResult.SUPERSEDED, null)
                                            }
                                        } else {
                                            invalidateUncertainTab(
                                                slot,
                                                service,
                                                tabId,
                                                frontRevision,
                                                attachmentId,
                                                previous,
                                                message,
                                            ) {
                                                onComplete(RendererAttachResult.INVALIDATED, message)
                                            }
                                        }
                                    }
                                }
                                slot.pendingAdoptions[attachmentId] = PendingAdoption(
                                    tabId,
                                    cancelAdoption,
                                    terminateAdoption,
                                )
                                try {
                                    adoptionWatchdog = commitTimeoutExecutor.schedule({
                                        execute {
                                            AppLog.w(TAG) { "renderer adoption timed out; discarding $tabId ($attachmentId)" }
                                            runCatching { service.discardPackage(tabId, attachmentId) }
                                                .onFailure {
                                                    AppLog.w(TAG, it) { "failed to discard timed-out adoption $tabId" }
                                                }
                                        }
                                    }, COMMIT_TIMEOUT_SECONDS, TimeUnit.SECONDS)
                                    adoptionFinalizer = commitTimeoutExecutor.schedule({
                                        execute {
                                            terminateAdoption("The renderer adoption did not finish", false)
                                        }
                                    }, ADOPTION_FINAL_TIMEOUT_SECONDS, TimeUnit.SECONDS)
                                    service.adoptCommittedPackage(
                                        tabId,
                                        attachmentId,
                                        object : IRendererAdoptionCallback.Stub() {
                                            override fun onAdoptionComplete(errorMessage: String?) {
                                                adoptionWatchdog?.cancel(false)
                                                adoptionFinalizer?.cancel(false)
                                                slot.pendingAdoptions.remove(attachmentId)
                                                if (adoptionCompleted.compareAndSet(false, true)) {
                                                    execute { publishAttachment(errorMessage) }
                                                }
                                            }
                                        },
                                    )
                                } catch (e: Exception) {
                                    adoptionWatchdog?.cancel(false)
                                    adoptionFinalizer?.cancel(false)
                                    slot.pendingAdoptions.remove(attachmentId)
                                    if (adoptionCompleted.compareAndSet(false, true)) {
                                        AppLog.e(TAG, e) { "failed to adopt tab $tabId ($fingerprint)" }
                                        val message = e.message ?: "The renderer adoption failed"
                                        execute { publishAttachment(message) }
                                    }
                                }
                            }
                        }
                    }
                }

                if (!packageReplaced) {
                    // The slot already runs this tab's package; nothing to
                    // commit or adopt, so embed immediately.
                    publishAttachment(null)
                } else {
                    // The commit is asynchronous: the renderer answers only
                    // after its main thread has mounted the Guest, which can
                    // take seconds and must never block the Host main thread
                    // (five-second input-dispatch ANR threshold). The result
                    // arrives on a binder thread and is relayed to the pool
                    // executor; a commit that never answers (dead process) is
                    // failed by the watchdog below.
                    val completed = AtomicBoolean(false)
                    val watchdog = commitTimeoutExecutor.schedule({
                        if (completed.compareAndSet(false, true)) {
                            execute {
                                AppLog.w(TAG) { "renderer commit timed out for $tabId ($attachmentId)" }
                                requestAdoption("The renderer commit timed out")
                            }
                        }
                    }, COMMIT_TIMEOUT_SECONDS, TimeUnit.SECONDS)
                    val commitCallback = object : IRendererCommitCallback.Stub() {
                        override fun onCommitComplete(errorMessage: String?) {
                            watchdog.cancel(false)
                            if (completed.compareAndSet(false, true)) {
                                execute { requestAdoption(errorMessage) }
                            }
                        }
                    }
                    try {
                        service.commitPackage(tabId, attachmentId, commitCallback)
                    } catch (e: Exception) {
                        watchdog.cancel(false)
                        if (completed.compareAndSet(false, true)) {
                            requestAdoption(e.message ?: "The renderer commit failed")
                        }
                    }
                }
            } catch (e: Exception) {
                AppLog.e(TAG, e) { "failed to attach tab $tabId ($fingerprint)" }
                val message = e.message ?: "The Guest could not be attached"
                val failedSlot = slots.firstOrNull {
                    it.pendingAttachments[attachmentId]?.tabId == tabId
                }
                val failedService = failedSlot?.service
                val failedPending = failedSlot?.pendingAttachments?.get(attachmentId)
                val invalidated = if (failedSlot != null && failedService != null && failedPending != null) {
                    invalidateUncertainAttachmentIfNeeded(
                        failedSlot,
                        failedService,
                        failedPending,
                        attachmentId,
                        previous,
                        message,
                        onComplete,
                    )
                } else {
                    false
                }
                if (invalidated) return@execute

                // The attach never reached a completion, so its pending stage
                // would otherwise linger until Home happened to clean it up.
                slots.forEach { it.pendingAttachments.remove(attachmentId) }
                restorePreviousTab(tabId, frontRevision, attachmentId, previous)
                mainHandler.post { onComplete(RendererAttachResult.FAILED, message) }
            }
        }
        if (!accepted) {
            mainHandler.post {
                onComplete(RendererAttachResult.FAILED, "The renderer process pool is closed")
            }
        }
    }

    /** Resolves a tab whose last pending attachment exits without an adoption
     *  acknowledgment after an earlier uncertain swap. Returns true when this
     *  method owns the terminal completion. Called on the pool executor. */
    private fun invalidateUncertainAttachmentIfNeeded(
        slot: Slot,
        service: IRendererService,
        pendingAttachment: PendingAttachment,
        attachmentId: String,
        previous: PreviousTabState?,
        message: String,
        onComplete: (RendererAttachResult, String?) -> Unit,
    ): Boolean {
        val shouldInvalidate = synchronized(slot) {
            val tabId = pendingAttachment.tabId
            slot.service === service && tabId in slot.tabIds &&
                slot.pendingAttachments[attachmentId] === pendingAttachment &&
                slot.pendingAttachments.values.none {
                    it.tabId == tabId && it !== pendingAttachment
                } &&
                slot.adoptionPublicationTrackers[tabId]
                    ?.shouldInvalidateFailedAttachment() == true
        }
        if (!shouldInvalidate) return false
        invalidateUncertainTab(
            slot,
            service,
            pendingAttachment.tabId,
            pendingAttachment.frontRevision,
            attachmentId,
            previous,
            message,
        ) {
            onComplete(RendererAttachResult.INVALIDATED, message)
        }
        return true
    }

    /** Terminates an unpublished attachment. Removal and the last-pending
     *  decision share this executor task and slot lock, so concurrent terminal
     *  exits cannot both defer invalidation. Called on the pool executor. */
    private fun rejectAttachment(
        slot: Slot,
        service: IRendererService,
        pendingAttachment: PendingAttachment,
        attachmentId: String,
        previous: PreviousTabState?,
        message: String,
        onComplete: (RendererAttachResult, String?) -> Unit,
        failure: Boolean = false,
    ) {
        if (failure) {
            AppLog.e(TAG) {
                "renderer rejected tab ${pendingAttachment.tabId} ($attachmentId): $message"
            }
        }
        val shouldInvalidate = synchronized(slot) {
            val tabId = pendingAttachment.tabId
            val removed = slot.pendingAttachments.remove(attachmentId, pendingAttachment)
            removed && slot.service === service && tabId in slot.tabIds &&
                slot.pendingAttachments.values.none { it.tabId == tabId } &&
                slot.adoptionPublicationTrackers[tabId]
                    ?.shouldInvalidateFailedAttachment() == true
        }
        if (shouldInvalidate) {
            invalidateUncertainTab(
                slot,
                service,
                pendingAttachment.tabId,
                pendingAttachment.frontRevision,
                attachmentId,
                previous,
                message,
            ) {
                onComplete(RendererAttachResult.INVALIDATED, message)
            }
            return
        }
        restoreSupersededAttachment(
            pendingAttachment.tabId,
            pendingAttachment.frontRevision,
            attachmentId,
            previous,
        ) {
            if (failure) {
                onComplete(RendererAttachResult.FAILED, message)
            } else {
                onComplete(RendererAttachResult.SUPERSEDED, null)
            }
        }
    }

    /** Invalidates a tab whose renderer root cannot be established. Called on
     *  the pool executor because invalidateTab is a blocking binder call. */
    private fun invalidateUncertainTab(
        slot: Slot,
        service: IRendererService,
        tabId: String,
        frontRevision: String,
        attachmentId: String,
        previous: PreviousTabState?,
        message: String,
        completion: () -> Unit,
    ) {
        AppLog.e(TAG) { "invalidating tab $tabId after adoption failure: $message" }
        runCatching { service.invalidateTab(tabId) }
            .onFailure { AppLog.w(TAG, it) { "failed to invalidate renderer tab $tabId" } }
        var invalidatedOwner: RendererTabAttachment? = null
        synchronized(slot) {
            if (slot.service === service) {
                val revision = slot.tabRevisions[tabId]
                val ownerAttachment = slot.tabAttachments[tabId]
                if (revision != null && ownerAttachment != null) {
                    invalidatedOwner = RendererTabAttachment(tabId, revision, ownerAttachment)
                }
                clearCommittedTab(slot, tabId, keepMembership = false)
                slot.pendingAttachments.entries.removeIf { it.value.tabId == tabId }
                slot.adoptionPublicationTrackers.remove(tabId)
            }
        }
        cancelPendingAdoptions(slot, tabId)
        invalidatedOwner?.let { owner ->
            mainHandler.post { onTabInvalidated(owner) }
        }
        restoreSupersededAttachment(tabId, frontRevision, attachmentId, previous) {
            completion()
        }
    }

    /** A superseded replacement was only staged, so the mounted Guest and its
     *  in-memory state are untouched. Discard that attachment's stage and put
     *  the previous slot metadata back before Home cleans up its registration. */
    private fun restoreSupersededAttachment(
        tabId: String,
        frontRevision: String,
        attachmentId: String,
        previous: PreviousTabState?,
        completion: () -> Unit,
    ) {
        val accepted = execute {
            try {
                val slot = previous?.slot ?: slots.firstOrNull { tabId in it.tabIds }
                slot?.pendingAttachments?.remove(attachmentId)
                runCatching { slot?.service?.discardPackage(tabId, attachmentId) }
                    .onFailure { AppLog.w(TAG, it) { "failed to discard superseded package $tabId" } }
                restorePreviousTab(tabId, frontRevision, attachmentId, previous)
            } finally {
                mainHandler.post { completion() }
            }
        }
        if (!accepted) mainHandler.post { completion() }
    }

    /** Restores the previous revision when replacing an existing tab fails.
     *  Home can then clean up the failed revision without closing the Guest
     *  whose surface and renderer state are still visible. */
    private fun restorePreviousTab(
        tabId: String,
        failedRevision: String,
        failedAttachmentId: String,
        previous: PreviousTabState?,
    ) {
        previous ?: return
        if (previous.slot.tabRevisions[tabId] != failedRevision ||
            previous.slot.tabAttachments[tabId] != failedAttachmentId
        ) {
            return
        }
        if (previous.profileJson == null) {
            previous.slot.tabProfiles.remove(tabId)
        } else {
            previous.slot.tabProfiles[tabId] = previous.profileJson
        }
        previous.slot.tabRevisions[tabId] = previous.frontRevision
        previous.slot.tabAttachments[tabId] = previous.attachmentId
        if (previous.packageBytes == null) {
            previous.slot.tabPackages.remove(tabId)
        } else {
            previous.slot.tabPackages[tabId] = previous.packageBytes
        }
    }

    /** Ships verified bytes over an fd; the renderer closes its dup after
     *  reading. The local descriptor is closed here — the binder transfer
     *  gives the renderer its own copy. */
    private fun feedPackage(
        service: IRendererService,
        tabId: String,
        packageBytes: ByteArray,
        profileJson: String?,
        frontRevision: String,
        attachmentId: String,
    ): String? {
        val temp = File.createTempFile("guest-feed", ".actr", appContext.cacheDir)
        try {
            temp.writeBytes(packageBytes)
            ParcelFileDescriptor.open(temp, ParcelFileDescriptor.MODE_READ_ONLY).use { fd ->
                return service.loadPackage(tabId, fd, profileJson, frontRevision, attachmentId)
            }
        } finally {
            temp.delete()
        }
    }

    /** Non-blocking ownership check used before restoring a previous tab after
     *  a failed navigation. Invalidated or dead renderer owners are not live. */
    fun isCommittedOwner(tabId: String, frontRevision: String, attachmentId: String): Boolean =
        slots.any { slot ->
            synchronized(slot) {
                slot.tabRevisions[tabId] == frontRevision &&
                    slot.tabAttachments[tabId] == attachmentId
            }
        }

    /** True while [frontRevision] is the tab's committed owner or still
     *  pending publication. A committed candidate starts its Guest before
     *  the Host adopts it, so its startup capability requests may carry a
     *  revision the Home registry has not activated yet. */
    fun isRevisionLiveOrPending(tabId: String, frontRevision: String): Boolean =
        slots.any { slot ->
            synchronized(slot) {
                slot.tabRevisions[tabId] == frontRevision ||
                    slot.pendingAttachments.values.any {
                        it.tabId == tabId && it.frontRevision == frontRevision
                    }
            }
        }

    /** Moves and resizes the renderer's window to the displayed tab's content
     *  area. The placement is read on the main thread. Activity-window path. */
    fun setViewport(tabId: String) {
        mainHandler.post {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@post
            val display = displayHostViews[tabId] ?: return@post
            val bounds = onScreenRect(display.hostView)
            runCatching { slot.service?.setViewport(tabId, bounds.left, bounds.top, bounds.width(), bounds.height()) }
                .onFailure { AppLog.w(TAG, it) { "failed to resize renderer window for $tabId" } }
        }
    }

    /** Resizes the tab's embedded surface host. SurfacePackage path. */
    fun setViewportEmbedded(tabId: String, width: Int, height: Int) {
        execute {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@execute
            runCatching { slot.service?.setViewportEmbedded(tabId, width, height) }
        }
    }

    /** Has the renderer re-add its window to the current host window. A
     *  recreated host Activity supplies a new window token. Activity-window
     *  path. */
    fun surfaceRecreated(tabId: String, activityToken: IBinder? = null) {
        mainHandler.post {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@post
            val display = displayHostViews[tabId] ?: return@post
            // The recreated Activity yields a new token; the stored one would
            // be stale and the renderer's showTab would treat it as unchanged
            // and skip re-adding the window.
            val token = activityToken ?: display.token
            displayHostViews[tabId] = DisplayHost(display.hostView, token)
            val bounds = onScreenRect(display.hostView)
            runCatching {
                slot.service?.surfaceRecreated(
                    tabId, token, bounds.left, bounds.top, bounds.width(), bounds.height(),
                )
            }.onFailure { AppLog.w(TAG, it) { "failed to re-attach renderer window for $tabId" } }
        }
    }

    /** Tells the renderer the host surface recreated its surface, so the tab's
     *  next settled Guest commit re-configures the embedded child.
     *  SurfacePackage path. */
    fun surfaceRecreatedEmbedded(tabId: String) {
        execute {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@execute
            runCatching { slot.service?.surfaceRecreatedEmbedded(tabId) }
        }
    }

    /** Removes the tab's renderer window while the host shows another content
     *  layer (a blank tab, the start page or a WebView). The Guest keeps running.
     *  Activity-window path. */
    fun hideTab(tabId: String) {
        mainHandler.post {
            displayHostViews.remove(tabId)
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@post
            runCatching { slot.service?.hideTab(tabId) }
                .onFailure { AppLog.w(TAG, it) { "failed to hide renderer window for $tabId" } }
        }
    }

    /** Whether the tab's renderer window takes window focus and the IME.
     *  The host turns this off while the user edits one of its own fields.
     *  Activity-window path. */
    fun setTabFocusable(tabId: String, focusable: Boolean) {
        mainHandler.post {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@post
            runCatching { slot.service?.setTabFocusable(tabId, focusable) }
                .onFailure { AppLog.w(TAG, it) { "failed to change renderer window focus for $tabId" } }
        }
    }

    /** Has the renderer draw the tab's view into a PNG thumbnail. The
     *  blocking binder transaction runs on a dedicated thread (never the pool
     *  executor), and the callback fires on the main thread with the PNG
     *  bytes, or null when the tab is gone or the capture failed. The caller
     *  decides how long to wait; a late result is discarded by its guard. */
    fun captureSnapshot(tabId: String, maxWidth: Int, callback: (ByteArray?) -> Unit) {
        execute {
            val service = slots.firstOrNull { tabId in it.tabIds }?.service
            if (service == null) {
                mainHandler.post { callback(null) }
                return@execute
            }
            snapshotExecutor.execute {
                val bytes = runCatching {
                    service.captureTab(tabId, maxWidth)?.use { fd ->
                        ParcelFileDescriptor.AutoCloseInputStream(fd).use { stream -> stream.readBytes() }
                    }
                }.onFailure { e -> AppLog.w(TAG, e) { "failed to capture tab $tabId" } }.getOrNull()
                mainHandler.post { callback(bytes) }
            }
        }
    }

    /** Releases only this attempt's staged or committed ownership. Another
     *  pending attempt for the same tab keeps the renderer and its stages alive. */
    fun closeTabIfAttachment(tabId: String, frontRevision: String, attachmentId: String) {
        execute {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@execute
            val service = slot.service
            val pending = slot.pendingAttachments[attachmentId]
            if (service != null && pending != null && invalidateUncertainAttachmentIfNeeded(
                    slot,
                    service,
                    pending,
                    attachmentId,
                    previous = null,
                    message = "The uncertain renderer attachment was closed",
                    onComplete = { _, _ -> },
                )
            ) {
                return@execute
            }
            // The slot lock serializes membership clearing with the
            // main-thread publication block, so a close cannot interleave
            // between the publication check and the surface swap.
            synchronized(slot) {
                slot.pendingAdoptions[attachmentId]?.cancel()
                slot.pendingAttachments.remove(attachmentId)
                runCatching { slot.service?.discardPackage(tabId, attachmentId) }
                    .onFailure { AppLog.w(TAG, it) { "failed to discard attachment $attachmentId" } }

                val hasPendingReplacement = slot.pendingAttachments.values.any { it.tabId == tabId }
                val activeMatches = slot.tabRevisions[tabId] == frontRevision &&
                    slot.tabAttachments[tabId] == attachmentId
                val hasCommittedOwner = slot.tabAttachments.containsKey(tabId)
                if (hasPendingReplacement) {
                    if (activeMatches) clearCommittedTab(slot, tabId, keepMembership = true)
                    return@execute
                }
                if (!activeMatches && hasCommittedOwner) return@execute

                runCatching { slot.service?.closeTab(tabId) }
                    .onFailure { AppLog.w(TAG, it) { "failed to release superseded tab $tabId" } }
                clearCommittedTab(slot, tabId, keepMembership = false)
            }
        }
    }

    private fun clearCommittedTab(slot: Slot, tabId: String, keepMembership: Boolean) {
        if (!keepMembership) {
            slot.tabIds.remove(tabId)
            slot.adoptionPublicationTrackers.remove(tabId)
        }
        slot.tabProfiles.remove(tabId)
        slot.tabPackages.remove(tabId)
        slot.tabRevisions.remove(tabId)
        slot.tabAttachments.remove(tabId)
    }

    private fun cancelPendingAdoptions(slot: Slot, tabId: String) {
        slot.pendingAdoptions.values
            .filter { it.tabId == tabId }
            .forEach { it.cancel() }
    }

    fun closeTab(tabId: String) {
        execute {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@execute
            // Same lock as the publication block: the membership clear must
            // not interleave between the publication check and the swap.
            synchronized(slot) {
                cancelPendingAdoptions(slot, tabId)
                slot.tabIds.remove(tabId)
                slot.tabProfiles.remove(tabId)
                slot.tabPackages.remove(tabId)
                slot.tabRevisions.remove(tabId)
                slot.tabAttachments.remove(tabId)
                slot.pendingAttachments.entries.removeIf { it.value.tabId == tabId }
                slot.adoptionPublicationTrackers.remove(tabId)
            }
            runCatching { slot.service?.closeTab(tabId) }
            onTabClosed(tabId)
        }
    }

    fun emitGuestEvent(tabId: String, eventName: String, payloadJson: String) {
        execute {
            val slot = slots.firstOrNull { tabId in it.tabIds } ?: return@execute
            val service = slot.service ?: return@execute
            // Scope the broadcast to the displayed revision: while a commit is
            // in flight the old guest is still on screen and a candidate root
            // is running off it — both must not react to the same event.
            val frontRevision = slot.tabRevisions[tabId].orEmpty()
            runCatching {
                CapabilityPayloadIO.write(appContext.cacheDir, payloadJson).use { fd ->
                    service.emitGuestEvent(tabId, frontRevision, eventName, fd)
                }
            }.onFailure { AppLog.e(TAG, it) { "failed to emit $eventName for $tabId" } }
        }
    }

    fun shutdown() {
        if (!closed.compareAndSet(false, true)) return
        execute {
            slots.forEach { slot ->
                synchronized(slot) {
                    slot.connection?.let { runCatching { appContext.unbindService(it) } }
                    slot.connection = null
                    slot.service = null
                    slot.fingerprint = null
                    slot.tabIds.clear()
                    slot.tabProfiles.clear()
                    slot.tabPackages.clear()
                    slot.tabRevisions.clear()
                    slot.tabAttachments.clear()
                    slot.pendingAttachments.clear()
                    slot.pendingAdoptions.clear()
                    slot.adoptionPublicationTrackers.clear()
                }
            }
        }
        executor.shutdown()
        snapshotExecutor.shutdown()
        commitTimeoutExecutor.shutdown()
    }

    /** Content-area bounds in host-window coordinates, the space the
     *  renderer's window is positioned in. Main thread only. */
    private fun onScreenRect(hostView: View): Rect {
        val location = IntArray(2)
        hostView.getLocationInWindow(location)
        return Rect(location[0], location[1], location[0] + hostView.width, location[1] + hostView.height)
    }

    /** Makes the tab's renderer window visible over its host view. Called on
     *  the main thread from the publication block. [activityToken] is the
     *  host Activity's; the renderer's window belongs to that Activity. */
    private fun showRendererWindow(
        service: IRendererService,
        tabId: String,
        hostView: View,
        activityToken: IBinder?,
    ) {
        if (activityToken == null) {
            // Without the Activity the window could only be a sub-window,
            // which disables the platform's text handles and selection.
            AppLog.e(TAG) { "no host Activity token; cannot show renderer window for $tabId" }
            return
        }
        displayHostViews[tabId] = DisplayHost(hostView, activityToken)
        val bounds = onScreenRect(hostView)
        runCatching {
            service.showTab(tabId, activityToken, bounds.left, bounds.top, bounds.width(), bounds.height())
        }.onFailure { AppLog.w(TAG, it) { "failed to show renderer window for $tabId" } }
    }

    private fun execute(block: () -> Unit): Boolean {
        return try {
            executor.execute(block)
            true
        } catch (_: RejectedExecutionException) {
            // The renderer process is being torn down and cannot accept more work.
            false
        }
    }

    // ---- slot management (pool executor only, except binding callbacks) ----

    private fun acquireSlot(tabId: String, fingerprint: String): Slot {
        slots.firstOrNull { tabId in it.tabIds }?.let { slot ->
            require(slot.fingerprint == fingerprint) { "The tab identity does not match its renderer origin" }
            return slot
        }
        slots.firstOrNull { it.fingerprint == fingerprint && it.service != null }?.let { slot ->
            slot.tabIds += tabId
            return slot
        }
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
        synchronized(idle) {
            idle.connection?.let { runCatching { appContext.unbindService(it) } }
            idle.connection = null
            idle.service = null
            idle.fingerprint = null
            idle.tabProfiles.clear()
            idle.tabPackages.clear()
            idle.tabRevisions.clear()
            idle.tabAttachments.clear()
            idle.pendingAttachments.clear()
            idle.pendingAdoptions.clear()
            idle.adoptionPublicationTrackers.clear()
        }
        return idle
    }

    private fun bindSlot(slot: Slot, fingerprint: String) {
        if (slot.service != null) {
            slot.fingerprint = fingerprint
            return
        }
        slot.connection?.let { runCatching { appContext.unbindService(it) } }
        slot.connection = null
        val latch = CountDownLatch(1)
        val connection = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName, binder: IBinder) {
                try {
                    if (slot.connection !== this) return
                    val service = IRendererService.Stub.asInterface(binder)
                    service.registerHost(hostCallback(slot, service))
                    slot.service = service
                    slot.fingerprint = fingerprint
                    slot.boundAtWallClockMs = System.currentTimeMillis()
                } catch (e: Exception) {
                    AppLog.e(TAG, e) { "failed to initialize renderer callback ${slot.serviceClass.simpleName}" }
                    synchronized(slot) { slot.service = null }
                } finally {
                    latch.countDown()
                }
            }

            override fun onServiceDisconnected(name: ComponentName) {
                handleProcessDeath(slot, this)
            }

            override fun onBindingDied(name: ComponentName) {
                handleProcessDeath(slot, this)
            }

            override fun onNullBinding(name: ComponentName) {
                latch.countDown()
            }
        }
        val intent = Intent(appContext, slot.serviceClass)
        slot.connection = connection
        try {
            check(appContext.bindService(intent, connection, Context.BIND_AUTO_CREATE)) {
                "bindService failed for ${slot.serviceClass.simpleName}"
            }
            check(latch.await(BIND_TIMEOUT_SECONDS, TimeUnit.SECONDS)) {
                "renderer process did not become ready in time"
            }
            check(slot.service != null) { "renderer returned a null binding" }
        } catch (e: Exception) {
            synchronized(slot) {
                if (slot.connection === connection) slot.connection = null
                slot.service = null
                slot.fingerprint = null
            }
            runCatching { appContext.unbindService(connection) }
            throw e
        }
    }

    private fun hostCallback(slot: Slot, targetService: IRendererService) = object : IRendererHost.Stub() {
        override fun onGuestReady(tabId: String) {
            AppLog.i(TAG) { "guest ready: $tabId (${slot.fingerprint})" }
        }

        override fun onGuestError(tabId: String, message: String) {
            AppLog.e(TAG) { "guest error: $tabId (${slot.fingerprint}): $message" }
        }

        override fun onGuestWindowTouched(tabId: String) {
            // A binder thread: the listeners read host state, so they run on
            // the main thread.
            mainHandler.post { guestWindowTouchedListeners.forEach { it(tabId) } }
        }

        override fun onGuestWindowBack(tabId: String) {
            mainHandler.post { guestWindowBackListeners.forEach { it(tabId) } }
        }

        override fun onCapabilityRequest(
            tabId: String,
            frontRevision: String?,
            requestId: String,
            moduleId: String,
            method: String,
            payloadFd: ParcelFileDescriptor?,
        ) {
            val requestRevision = frontRevision.orEmpty()
            val responded = AtomicBoolean(false)
            val completion: (KeelCapabilityResult) -> Unit = { result ->
                if (responded.compareAndSet(false, true)) {
                    completeCapability(targetService, requestId, result)
                }
            }
            val accepted = execute request@{
                val fingerprint = slot.fingerprint
                // A committed candidate starts its Guest as soon as the
                // renderer commits, before the Host adopts it, so the request
                // may legitimately carry a pending attachment's revision.
                val pending = slot.pendingAttachments.values.firstOrNull {
                    it.tabId == tabId && it.frontRevision == requestRevision
                }
                if (payloadFd == null || fingerprint == null || tabId !in slot.tabIds ||
                    requestRevision.isEmpty() ||
                    (slot.tabRevisions[tabId] != requestRevision && pending == null)
                ) {
                    payloadFd?.close()
                    completion(KeelCapabilityResult.failure("The renderer origin is unavailable"))
                    return@request
                }
                try {
                    val request = KeelCapabilityRequest(
                        tabId = tabId,
                        frontRevision = requestRevision,
                        fingerprint = fingerprint,
                        profileJson = pending?.profileJson ?: slot.tabProfiles[tabId],
                        packageBytes = pending?.packageBytes ?: slot.tabPackages[tabId],
                        moduleId = moduleId,
                        method = method,
                        payloadJson = CapabilityPayloadIO.read(payloadFd),
                    )
                    capabilityHandler.handle(request, completion)
                } catch (e: Exception) {
                    AppLog.e(TAG, e) { "capability dispatch failed: $moduleId.$method" }
                    completion(KeelCapabilityResult.failure(e.message ?: "Capability dispatch failed"))
                }
            }
            if (!accepted) payloadFd?.close()
        }
    }

    private fun completeCapability(
        targetService: IRendererService,
        requestId: String,
        result: KeelCapabilityResult,
    ) {
        execute {
            runCatching {
                CapabilityPayloadIO.write(appContext.cacheDir, result.payload).use { fd ->
                    targetService.resolveCapability(requestId, result.success, fd)
                }
            }.onFailure { AppLog.e(TAG, it) { "failed to return capability result $requestId" } }
        }
    }

    private fun handleProcessDeath(slot: Slot, connection: ServiceConnection) {
        execute {
            if (slot.connection !== connection) return@execute
            val fingerprint = slot.fingerprint ?: return@execute
            val boundAtWallClockMs = slot.boundAtWallClockMs
            // Capture cleanup targets in the same lock that clears the slot.
            // Publication either wins and is included here, or observes the
            // cleared slot and cannot publish after process death.
            val (affectedTabs, pendingAdoptions) = synchronized(slot) {
                val affectedTabs = slot.tabIds.mapNotNull { tabId ->
                    val revision = slot.tabRevisions[tabId] ?: return@mapNotNull null
                    val attachment = slot.tabAttachments[tabId] ?: return@mapNotNull null
                    RendererTabAttachment(tabId, revision, attachment)
                }.toSet()
                val pendingAdoptions = slot.pendingAdoptions.values.toList()
                slot.connection = null
                slot.service = null
                slot.fingerprint = null
                slot.boundAtWallClockMs = 0L
                slot.tabIds.clear()
                slot.tabProfiles.clear()
                slot.tabPackages.clear()
                slot.tabRevisions.clear()
                slot.tabAttachments.clear()
                slot.pendingAttachments.clear()
                slot.pendingAdoptions.clear()
                slot.adoptionPublicationTrackers.clear()
                Pair(affectedTabs, pendingAdoptions)
            }
            val exitKind = exitKindFor(readRendererExitInfo(slot, boundAtWallClockMs))
            AppLog.e(TAG) { "renderer process died: $fingerprint, tabs=${affectedTabs.map { it.tabId }}" }
            runCatching { appContext.unbindService(connection) }
            pendingAdoptions.forEach {
                it.terminate("The renderer disconnected during adoption", true)
            }
            mainHandler.post { onRendererExited(fingerprint, affectedTabs, exitKind) }
        }
    }

    /** Retries briefly: the platform records the exit asynchronously, so the
     *  first read can race the write and return nothing or REASON_UNKNOWN. */
    private fun readRendererExitInfo(slot: Slot, sinceWallClockMs: Long): ApplicationExitInfo? {
        val manager = appContext.getSystemService(ActivityManager::class.java) ?: return null
        val processName = rendererProcessName(slot)
        var unknown: ApplicationExitInfo? = null
        repeat(EXIT_INFO_LOOKUP_ATTEMPTS) { attempt ->
            val entry = runCatching {
                manager.getHistoricalProcessExitReasons(appContext.packageName, 0, 10)
            }.getOrDefault(emptyList()).firstOrNull {
                it.processName == processName && it.timestamp >= sinceWallClockMs
            }
            if (entry != null && entry.reason != ApplicationExitInfo.REASON_UNKNOWN) return entry
            if (entry != null) unknown = entry
            if (attempt < EXIT_INFO_LOOKUP_ATTEMPTS - 1) {
                try {
                    Thread.sleep(EXIT_INFO_LOOKUP_DELAY_MS)
                } catch (_: InterruptedException) {
                    Thread.currentThread().interrupt()
                    return unknown
                }
            }
        }
        return unknown
    }

    private fun exitKindFor(entry: ApplicationExitInfo?): RendererExitKind =
        classifyRendererExit(entry?.reason, entry?.status ?: 0, entry?.importance ?: 0)

    private fun rendererProcessName(slot: Slot): String =
        slot.processName ?: runCatching {
            appContext.packageManager
                .getServiceInfo(ComponentName(appContext, slot.serviceClass), 0)
                .processName
        }.getOrNull()?.also { slot.processName = it }
            ?: "${appContext.packageName}:renderer${slot.serviceClass.simpleName.takeLast(1)}"

    companion object {
        private const val TAG = "RendererProcessPool"
        private const val BIND_TIMEOUT_SECONDS = 15L
        // The renderer answers its own attach timeout in 15s; add margin so
        // the watchdog only fires when the renderer fell silent (dead process).
        private const val COMMIT_TIMEOUT_SECONDS = 20L
        // Give the cancellation transaction time to reach the renderer before
        // invalidating the uncertain tab and completing the pending attach.
        private const val ADOPTION_FINAL_TIMEOUT_SECONDS = COMMIT_TIMEOUT_SECONDS + 5L
        // The exit record is written asynchronously; retry briefly so a
        // missing record is not mistaken for a reclaim.
        private const val EXIT_INFO_LOOKUP_ATTEMPTS = 5
        private const val EXIT_INFO_LOOKUP_DELAY_MS = 100L
    }
}
