package io.actrium.app.home

import android.app.Dialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.InputType
import android.util.TypedValue
import android.view.Gravity
import android.view.PixelCopy
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.OnBackPressedCallback
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.PopupWindow
import android.widget.TextView
import androidx.activity.viewModels
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import io.actrium.actr.ActrException
import io.actrium.app.R
import io.actrium.app.core.actr.ActrLinkInvite
import io.actrium.app.core.actr.ActrPackageVerifier
import io.actrium.app.BuildConfig
import io.actrium.app.core.actr.RealmFrontResolver
import io.actrium.app.core.actr.RealmJoinService
import io.actrium.app.core.log.AppLog
import io.actrium.app.data.database.BrowserBookmarkItem
import io.actrium.app.data.repository.AppBookmarkRepository
import io.actrium.app.data.repository.BrowserDataRepository
import io.actrium.app.data.sync.BrowserSyncStack
import io.actrium.app.databinding.ActivityHomeBinding
import io.actrium.app.renderer.GuestPresentation
import io.actrium.app.renderer.RendererAttachResult
import io.actrium.app.renderer.RendererExitKind
import io.actrium.app.renderer.RendererProcessPool
import io.actrium.app.renderer.RendererTabAttachment
import io.actrium.app.renderer.KeelCapabilityResult
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

/**
 * Native shell home page — a dumb View.
 *
 * All navigation decisions live in [HomeNavigationStateMachine] (pure Kotlin),
 * hosted by [HomeViewModel]. This class only:
 *  - forwards address-bar submissions and invite-sheet redemptions,
 *  - renders [HomeUiState] into the address bar,
 *  - performs one-shot [HomeEffect]s as dialogs (single instance each, so a
 *    duplicate event replaces the dialog instead of stacking).
 *
 * The content area is shared between the guest renderer surface and the
 * WebView (http/https addresses); exactly one is visible at a time.
 * Verification details go to the logs, failures go to a modal alert (macOS
 * presentRealmLinkError), never into the content area.
 */
class HomeActivity : AppCompatActivity() {

    private lateinit var binding: ActivityHomeBinding
    private val guestFileImporter = GuestFileImportController(this) { binding.flGuestContent }
    private val guestSpeech = GuestSpeechController(this) { tabId, eventName, payload ->
        rendererPool.emitGuestEvent(tabId, eventName, payload)
    }
    private val guestTts = GuestTtsController(this)
    private val guestStorage: GuestLocalStorage by lazy { GuestLocalStorage(applicationContext, importer = guestFileImporter) }
    private val browserDataRepository: BrowserDataRepository by lazy {
        BrowserSyncStack.getInstance(applicationContext).repository
    }
    private val appBookmarkRepository: AppBookmarkRepository by lazy {
        AppBookmarkRepository(applicationContext)
    }
    private val permissionController: GuestPermissionController by lazy {
        GuestPermissionController(this, ::isFrontRevisionLive)
    }
    private val frontRevisionRegistry = FrontRevisionRegistry()
    private val realmServiceInvoker: RealmServiceInvoker by lazy {
        RealmServiceInvoker(
            context = applicationContext,
            frontRevisions = frontRevisionRegistry,
            isRevisionLive = ::isFrontRevisionLive,
            eventSink = { tabId, eventName, payload ->
                rendererPool.emitGuestEvent(tabId, eventName, payload)
            },
            onReconnect = ::onServiceReconnect,
        )
    }
    /** about:actr-discovery state; every Verifier call stays in this process. */
    private val realmDiscovery: RealmDiscoverySession by lazy {
        RealmDiscoverySession(
            scope = lifecycleScope,
            openSources = ::discoverySources,
            isDiscoveryTabOpen = { tabId ->
                tabId == SystemPage.ActrDiscovery.tabId && GuestTabStore.tabs().any { it.tabId == tabId }
            },
            // A Discovery page opened from a tab's page menu names that tab in
            // its address; the page selects it instead of the picker.
            discoverySourceTabId = { tabId ->
                GuestTabStore.tabs()
                    .firstOrNull { it.tabId == tabId }
                    ?.let { SystemPage.discoverySource(it.address) }
            },
            connect = ::connectDiscoverySource,
            publish = { tabId, payload ->
                rendererPool.emitGuestEvent(tabId, "realmDiscoveryProgress", payload)
            },
        )
    }
    private val capabilityBroker: KeelCapabilityBroker by lazy {
        KeelCapabilityBroker(
            authorizer = permissionController,
            onTabTitle = viewModel::setGuestTitle,
            onReportError = { DiagnosticLog.save(applicationContext, it) },
            fileExporter = guestFileExporter,
            serviceInvoker = realmServiceInvoker,
            clipboardWriter = KeelCapabilityBroker.ClipboardWriter { _, text, completion ->
                runOnUiThread {
                    try {
                        val clipboard = getSystemService(android.content.ClipboardManager::class.java)
                        clipboard.setPrimaryClip(android.content.ClipData.newPlainText("Actrium Guest", text))
                        completion(KeelCapabilityResult.success())
                    } catch (e: Exception) {
                        completion(KeelCapabilityResult.failure(e.message ?: "Could not write the clipboard"))
                    }
                }
            },
            localStorage = guestStorage,
            fileImporter = guestFileImporter,
            speechRecognizer = guestSpeech,
            textToSpeech = guestTts,
            viewStateReporter = KeelCapabilityBroker.ViewStateReporter { tabId, offsets, completion ->
                runOnUiThread {
                    GuestTabStore.updateScrollOffsets(
                        tabId,
                        offsets.mapValues { ScrollOffset(it.value.first, it.value.second) },
                    )
                    completion(KeelCapabilityResult.success())
                }
            },
            systemPageHandler = systemPageHandler,
            topologySelector = KeelCapabilityBroker.TopologySelector { request, edges, completion ->
                lifecycleScope.launch {
                    try {
                        realmServiceInvoker.selectTopology(request, edges)
                        onTopologyChanged(request.tabId, request.frontRevision)
                        completion(KeelCapabilityResult.success())
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        completion(
                            KeelCapabilityResult.failure(
                                e.message ?: "Could not select the application topology",
                            ),
                        )
                    }
                }
            },
            isFrontRevisionCurrent = ::isFrontRevisionLive,
        )
    }
    private val rendererPool: RendererProcessPool by lazy {
        RendererProcessPool(
            context = applicationContext,
            onRendererExited = { _, attachments, exitKind ->
                attachments.forEach(::closeInvalidatedGuestSession)
                val now = SystemClock.elapsedRealtime()
                lastSilentReloadAtMs.entries.removeIf { now - it.value >= SILENT_RELOAD_WINDOW_MS }
                // One silent reload per tab per window: a guest that crashes
                // (or is reclaimed) again immediately shows the crash dialog
                // instead of reloading forever.
                val silentAttachments = if (exitKind == RendererExitKind.RECLAIMED) {
                    attachments.filterNot { hadRecentSilentReload(it.tabId, now) }
                } else {
                    emptyList()
                }
                if (silentAttachments.isNotEmpty()) {
                    silentAttachments.forEach { attachment ->
                        lastSilentReloadAtMs[attachment.tabId] = now
                        reclaimedTabs[attachment.tabId] = attachment.attachmentId
                    }
                    resumeReclaimedTabs()
                }
                val silentTabIds = silentAttachments.map { it.tabId }.toSet()
                val crashedTabIds = attachments.map { it.tabId }.filterNot { it in silentTabIds }
                if (crashedTabIds.isNotEmpty()) {
                    presentError(
                        "App temporarily unavailable",
                        DiagnosticLog.failure(
                            this, currentTabAddress(crashedTabIds.first()),
                            "Renderer exited: $exitKind", "GUEST_ROOT_CRASHED",
                        ),
                    )
                }
            },
            capabilityHandler = capabilityBroker,
            onTabClosed = { tabId -> closeGuestSessions(setOf(tabId)) },
            onTabInvalidated = ::closeInvalidatedGuestSession,
        )
    }
    private lateinit var guestSurfaceController: GuestSurfaceController
    private lateinit var webView: WebView

    /** The web tab currently shown in the WebView, null while a guest or a
     *  blank tab owns the content area. */
    private var currentWebTabId: String? = null

    /** The tab owning whatever the content area currently shows, web or guest. */
    private val displayedContentTabId: String?
        get() = currentWebTabId ?: guestSurfaceController.showingTabId

    /** Per-tab navigation history for browser-style back/forward. History
     *  never crosses tabs: each tab owns its stacks. The WebView owns in-page
     *  history within one continuous web stretch of the displayed tab; these
     *  stacks cover address-bar navigations, including actr guests and
     *  web/actr conversions (which keep the same tab ID). */
    private class TabHistory {
        val backStack = mutableListOf<String>()
        val forwardStack = mutableListOf<String>()
        var currentAddress: String? = null

        /** WebView back/forward state saved before its history is cleared
         *  (guest attachment, tab switch), so returning to this web stretch
         *  restores the earlier in-page entries instead of losing them. */
        var webViewState: Bundle? = null
        var webViewStateUrl: String? = null
    }

    private val histories = mutableMapOf<String, TabHistory>()

    /** A back/forward restore whose navigation is still in flight. The tab's
     *  stacks are NOT mutated when the restore starts — only when its
     *  navigation completes (matched by [generation]) is the mutation
     *  committed. Failure, cancellation, or a superseding navigation simply
     *  drops the token, leaving the stacks untouched. */
    private data class PendingRestore(
        val tabId: String,
        val isBack: Boolean,
        val generation: Int,
    )

    private var pendingRestore: PendingRestore? = null

    /** The last Verifier verdict per tab, keyed by the Front revision it judged. */
    private class AssuranceVerdict(val frontRevision: String, val assurance: RealmAssurance)

    private val assuranceVerdicts = mutableMapOf<String, AssuranceVerdict>()
    private var assuranceTabId: String? = null
    private var assuranceFrontRevision: String? = null
    private var assurancePoll: Job? = null
    private var assuranceExpiry: Job? = null

    /** True while the WebView's next history callback comes from a shell
     *  navigation or a back/forward traversal, not a new in-page branch. */
    private var webHistoryTraversal = false

    /** True while the invite sheet on screen belongs to a pending restore;
     *  redeeming transfers the token, dismissing abandons it. */
    private var inviteBelongsToRestore = false

    /** Generation of a submit that merely reloads an already-selected tab
     *  (overview/favorites/session restore), not a new navigation. */
    private var tabReloadGeneration: Int? = null

    private fun historyFor(tabId: String): TabHistory = histories.getOrPut(tabId) { TabHistory() }

    /** Feeds the latest saved offsets when a fresh renderer root mounts. */
    private fun profileWithScrollOffsets(tab: GuestTabStore.GuestTab): String =
        GuestTabRestore.profileWithOffsets(tab.profileJson!!, tab.scrollOffsets)

    private val viewModel: HomeViewModel by viewModels {
        HomeViewModelFactory(
            realmResolver = RealmFrontResolver(applicationContext),
            joinService = RealmJoinService(applicationContext),
            verifier = ActrPackageVerifier(applicationContext),
        )
    }
    private var inviteDialog: AlertDialog? = null
    private var errorDialog: AlertDialog? = null
    /** The page menu when it needs a window of its own (see [showPageMenu]). */
    private var pageMenuDialog: Dialog? = null
    private var latestGuestAttachRevision: String? = null
    /** Reclaimed tabs mapped to the attachment whose renderer died. The
     *  active one reattaches on resume; the others restore lazily. */
    private val reclaimedTabs = mutableMapOf<String, String>()
    /** Last silent reload per tab, to stop a crash loop from reloading forever. */
    private val lastSilentReloadAtMs = mutableMapOf<String, Long>()
    private var awaitingOverviewResult = false
    private var overviewSelectionVersion = 0L
    private lateinit var startPageView: StartPageView
    /** The address field owns focus: the bar is in its editing layout. */
    private var isEditingAddress = false

    /** The window is temporarily marked as wanting the keyboard for the
     *  address bar, until it holds the window focus again. */
    private var restoreSoftInputModeWhenFocused = false
    /** Tracks the keyboard so dismissing it ends address editing. */
    private var addressKeyboardVisible = false
    /** Tallest content height seen, the baseline for keyboard detection. */
    private var addressRootHeight = 0
    /** Pending confirmation that the keyboard really left address editing. */
    private var addressKeyboardDismissalCheck: Runnable? = null
    /** Whether the edge-to-edge status bar has been restyled for the shell. */
    private var statusBarConfigured = false
    /** Whether the back circle was expanded into the back/forward pair. */
    private var navAreaExpanded = false
    private val guestFileExporter = GuestFileExporter(this, guestFileImporter, ::isFrontRevisionLive) { request, capability ->
        permissionController.hasActiveGrant(request, capability)
    }

    private val historyPageIndices = mutableMapOf<String, Int>()

    private val systemPageHandler = object : KeelCapabilityBroker.SystemPageHandler {
        override fun open(tabId: String, id: String, completion: (KeelCapabilityResult) -> Unit) {
            lifecycleScope.launch {
                val address = when (tabId) {
                    SystemPage.History.tabId -> {
                        HistoryStore.refresh()
                        HistoryStore.all().firstOrNull { it.address == id }?.address
                    }
                    SystemPage.Bookmarks.tabId -> mergedBookmarks()
                        .firstOrNull { it.id == id }?.address
                    else -> null
                }
                val entry = address?.let(AddressEntry::parse)
                if (address != null && (entry is AddressEntry.Web || entry is AddressEntry.Realm)) {
                    submitNavigation(address)
                    completion(KeelCapabilityResult.success())
                } else {
                    completion(KeelCapabilityResult.failure("The item is no longer in the library"))
                }
            }
        }

        override fun remove(tabId: String, id: String, completion: (KeelCapabilityResult) -> Unit) {
            lifecycleScope.launch {
                val removed = when (tabId) {
                    SystemPage.History.tabId -> HistoryStore.removeNow(id)
                    SystemPage.Bookmarks.tabId -> {
                        val bookmark = mergedBookmarks().firstOrNull { it.id == id }
                        bookmark?.let { FavoriteStore.removePersisted(it.address) } ?: false
                    }
                    else -> false
                }
                if (removed) refreshSystemPage(tabId)
                completion(
                    if (removed) KeelCapabilityResult.success()
                    else KeelCapabilityResult.failure("The item is no longer in the library"),
                )
            }
        }

        override fun setPage(tabId: String, index: Int, completion: (KeelCapabilityResult) -> Unit) {
            if (tabId != SystemPage.History.tabId || index < 0) {
                completion(KeelCapabilityResult.failure("Invalid history page"))
                return
            }
            historyPageIndices[tabId] = index
            lifecycleScope.launch {
                refreshSystemPage(tabId)
                completion(KeelCapabilityResult.success())
            }
        }

        override fun discovery(
            tabId: String,
            method: String,
            input: JSONObject,
            completion: (KeelCapabilityResult) -> Unit,
        ) {
            realmDiscovery.handle(tabId, method, input, completion)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        GuestTabStore.init(applicationContext)
        FavoriteStore.init(applicationContext)
        HistoryStore.init(applicationContext)
        binding = ActivityHomeBinding.inflate(layoutInflater)
        setContentView(binding.root)
        configureKeyboardAvoidance()

        // The content area hosts the guest: on API 33+ the renderer's surface
        // is embedded in a SurfaceView; below that the guest lives in a window
        // of the renderer process over a placeholder view.
        val guestHostView: View = if (GuestPresentation.useEmbeddedSurface) {
            SurfaceView(this)
        } else {
            View(this)
        }
        binding.flGuestContent.addView(
            guestHostView,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        guestSurfaceController = GuestSurfaceController(guestHostView, rendererPool) { tabId ->
            guestFileImporter.showVideosFor(tabId)
            // The bar names whatever page the content area shows, so a surface
            // commit or a blank switch repaints it.
            renderAddressBarText()
        }
        // The overview captures the tab it leaves behind only when it opens.
        // A tab replaced by another page (a system page such as Discovery, a
        // new tab, the WebView or the start page) must record its last frame
        // here, or its card falls back to the black card background.
        guestSurfaceController.onDisplayedGuestLeaving = ::captureGuestCard
        // While the address bar is edited, the Guest's window is kept from
        // taking focus (see onAddressFocusChanged). A touch on the Guest means
        // the user is done with the address bar, so leave editing before the
        // touch is handled: otherwise tapping a Guest field would only move
        // the address bar's caret and typing would go to the address bar.
        // Both listeners are no-ops on the embedded path.
        guestSurfaceController.onGuestWindowTouched {
            if (isEditingAddress) exitAddressEditing(hideKeyboard = false)
        }
        // The Guest's window holds the window focus while a Guest tab is
        // displayed, so the system delivers Back to that window, not to this
        // Activity. Run the usual Back handling in the host.
        guestSurfaceController.onGuestWindowBack { onBackRequested() }

        // Web pages share the content area with the guest surface; exactly
        // one of the two is visible at a time.
        webView = WebView(this)
        webView.visibility = View.GONE
        binding.flGuestContent.addView(
            webView,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        configureWebView()

        // The new-tab start page sits above the content views; shown whenever
        // there is no page open.
        startPageView = StartPageView(this).apply {
            visibility = View.GONE
            onOpen = { address -> submitNavigation(address) }
        }
        // The merged history list republishes after every local write or
        // shared refresh; redraw only while the start page is on screen.
        HistoryStore.onChanged = {
            if (startPageView.visibility == View.VISIBLE) startPageView.refresh()
        }
        binding.flGuestContent.addView(
            startPageView,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )

        // Round buttons are white now, so their white vector glyphs take a
        // dark tint (same for the view switcher and the edit-close X).
        val darkGlyph = Color.parseColor("#1D1D1F")
        binding.ivBack.setColorFilter(darkGlyph)
        binding.ivNavBack.setColorFilter(darkGlyph)
        binding.ivNavForward.setColorFilter(darkGlyph)
        binding.ivTabs.setColorFilter(darkGlyph)

        binding.ivBack.setOnClickListener { showNavigationButtons() }
        binding.ivNavBack.setOnClickListener { navigateBack() }
        binding.ivNavForward.setOnClickListener { navigateForward() }
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = onBackRequested()
        })
        binding.ivTabs.setOnClickListener { onTabsButtonClick() }
        binding.ivAddressLeading.setOnClickListener { onAddressLeadingClick() }
        binding.ivAddressTrailing.setOnClickListener { onAddressTrailingClick() }
        binding.ivClear.setOnClickListener { binding.etAddress.setText("") }
        binding.etAddress.setOnFocusChangeListener { _, focused -> onAddressFocusChanged(focused) }
        binding.etAddress.setOnEditorActionListener { _, actionId, _ ->
            if (actionId == EditorInfo.IME_ACTION_GO) {
                submitNavigation(binding.etAddress.text.toString())
                exitAddressEditing()
                true
            } else {
                false
            }
        }
        binding.etAddress.addTextChangedListener(object : android.text.TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit

            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit

            override fun afterTextChanged(s: android.text.Editable?) = updateAddressBarMode()
        })

        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                launch {
                    viewModel.state.collect { state ->
                        state.guestTitles.forEach { (tabId, title) ->
                            GuestTabStore.updateTitle(tabId, title)
                            // Same as onReceivedTitle for web pages: refresh
                            // the recorded Realm row in place instead of
                            // inserting another visit. The entry outlives a
                            // guest-to-web conversion, so only actr addresses
                            // may take their title from it.
                            GuestTabStore.tabs().firstOrNull { it.tabId == tabId }
                                ?.address
                                ?.takeIf { it.startsWith("actr://") }
                                ?.let { address -> HistoryStore.updateTitle(title, address) }
                        }
                        // The guest titles above feed the resting text, so
                        // render after applying them.
                        renderAddressBarText(state.addressBarText)
                        updateAddressBarMode()
                    }
                }
                launch { viewModel.effects.collect(::performEffect) }
                launch { viewModel.verifiedFronts.collect(::loadVerifiedFront) }
                launch { viewModel.webNavigations.collect(::loadWebPage) }
                launch { viewModel.systemPageNavigations.collect(::loadSystemPage) }
            }
        }

        val restoredActive = GuestTabStore.activeTab()
        when {
            restoredActive == null -> showStartPage()
            restoredActive.isLoaded -> {
                // The verified package and renderer state survived the Activity.
                // Reattach them instead of restarting the Guest through a network
                // navigation; a disk-restored tab has no package and resolves below.
                reattachLoadedGuest(restoredActive)
                viewModel.displayAddress(restoredActive.address)
                syncCurrentEntry(restoredActive.tabId, restoredActive.address)
            }
            else -> {
                // Persisted sessions only carry addresses. Resolve the active
                // address through verification; other tabs resolve lazily.
                submitNavigation(restoredActive.address)
            }
        }
    }

    /**
     * Reattaches an already-loaded guest tab on its surface (launch restore,
     * overview selection, back/forward history restore), reusing the
     * renderer's live guest state instead of reloading the package.
     */
    private fun reattachLoadedGuest(tab: GuestTabStore.GuestTab) {
        hideWebContent()
        val attachmentId = UUID.randomUUID().toString()
        frontRevisionRegistry.activate(tab.tabId, tab.frontRevision!!, attachmentId)
        showGuestSurface(
            tabId = tab.tabId,
            fingerprint = tab.fingerprint!!,
            packageBytes = tab.packageBytes!!,
            profileJson = profileWithScrollOffsets(tab),
            frontRevision = tab.frontRevision!!,
            attachmentId = attachmentId,
            reuseLoaded = true,
            // Refresh Forward once the attach publishes the tab.
            onComplete = { _, _, _ -> updateNavButtons() },
        )
    }

    /**
     * Silently restores the visible guest after the OS reclaimed its renderer
     * process. Runs on resume: respawning a renderer while the app is hidden
     * would only invite another reclaim. Other evicted tabs stay loaded in
     * [GuestTabStore] and reattach lazily when the user selects them.
     */
    private fun resumeReclaimedTabs(
        isResumed: Boolean = lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED),
    ) {
        if (reclaimedTabs.isEmpty()) return
        if (!isResumed) return
        // Only the user's current selection may be restored automatically. A
        // tab the user has since switched away from stays lazy: selecting it
        // reattaches from the loaded package through the normal path.
        val tabId = GuestTabStore.activeTabId?.takeIf { it in reclaimedTabs } ?: run {
            reclaimedTabs.clear()
            return
        }
        if (currentWebTabId != null) {
            // The content area shows a web tab; the evicted guest is not
            // visible and restores when the user selects it again.
            reclaimedTabs.clear()
            return
        }
        if (startPageView.visibility == View.VISIBLE) {
            // The user asked for the start page; the tab restores on selection.
            reclaimedTabs.clear()
            return
        }
        if (viewModel.state.value.loading) {
            // A navigation is in flight and owns the content area.
            reclaimedTabs.clear()
            return
        }
        val tab = GuestTabStore.tabs().firstOrNull { it.tabId == tabId } ?: run {
            reclaimedTabs.clear()
            return
        }
        val deadAttachmentId = reclaimedTabs[tab.tabId]
        val pendingTabId = guestSurfaceController.pendingTabId
        if (pendingTabId != null) {
            val pendingIsDeadOwner = pendingTabId == tab.tabId &&
                deadAttachmentId != null &&
                guestSurfaceController.pendingAttachmentId == deadAttachmentId
            if (!pendingIsDeadOwner) {
                // A newer attach owns the content area; never cancel it.
                if (pendingTabId == tab.tabId) reclaimedTabs.remove(tab.tabId)
                return
            }
        }
        val showingTabId = guestSurfaceController.showingTabId
        if (showingTabId != null && showingTabId != tab.tabId) {
            // A different, healthy guest owns the content area; the reclaimed
            // tab restores when the user selects it again.
            reclaimedTabs.clear()
            return
        }
        if (showingTabId == tab.tabId &&
            guestSurfaceController.displayedAttachmentId != deadAttachmentId
        ) {
            // A newer attach already restored this tab.
            reclaimedTabs.remove(tab.tabId)
            return
        }
        AppLog.i(TAG) { "reloading reclaimed renderer tab ${tab.tabId} (${tab.address})" }
        reclaimedTabs.clear()
        if (showingTabId == tab.tabId || pendingTabId != null) {
            // Drop only this tab's dead owner (or its own attach that can
            // never complete) before the new attachment.
            guestSurfaceController.showBlank()
        }
        if (!tab.isLoaded) {
            // A tab restored from disk has no verified package: resolve its
            // address through the normal navigation path.
            submitNavigation(tab.address)
            return
        }
        reattachLoadedGuest(tab)
        viewModel.displayAddress(tab.address)
        syncCurrentEntry(tab.tabId, tab.address)
    }

    private fun hadRecentSilentReload(tabId: String, now: Long): Boolean {
        val last = lastSilentReloadAtMs[tabId] ?: return false
        return now - last < SILENT_RELOAD_WINDOW_MS
    }

    /**
     * Presents a guest surface in the content area. Every guest attach goes
     * through here: the start page view is the last child of the content
     * stack and would paint above the surface, so it is dismissed before the
     * guest takes over.
     */
    private fun showGuestSurface(
        tabId: String,
        fingerprint: String,
        packageBytes: ByteArray?,
        profileJson: String,
        frontRevision: String,
        attachmentId: String,
        reuseLoaded: Boolean = false,
        isSystemPage: Boolean = false,
        shouldEmbed: () -> Boolean = { true },
        beforeCommit: () -> Unit = {},
        onComplete: (result: RendererAttachResult, errorMessage: String?, embedded: Boolean) -> Unit =
            { _, _, _ -> },
    ) {
        hideStartPage()
        guestSurfaceController.showGuest(
            tabId = tabId,
            fingerprint = fingerprint,
            packageBytes = packageBytes,
            profileJson = profileJson,
            frontRevision = frontRevision,
            attachmentId = attachmentId,
            reuseLoaded = reuseLoaded,
            isSystemPage = isSystemPage,
            shouldEmbed = shouldEmbed,
            beforeCommit = beforeCommit,
            onComplete = onComplete,
        )
    }

    private fun loadVerifiedFront(front: VerifiedRealmFront) {
        if (!viewModel.isNavigationCurrent(front.navigationGeneration)) return
        hideStartPage()
        val resolved = front.resolved
        val profileJson = JSONObject()
            .put("entry", resolved.verified.manifest.entry)
            .put("address", resolved.address)
            .put("realmName", resolved.realmName)
            .put("displayName", resolved.displayName)
            .put("issuerUrl", resolved.profile.issuerUrl)
            .put("providerId", resolved.profile.providerId)
            .put("frontType", resolved.profile.packageType)
            .put("applicationTemplateId", resolved.profile.applicationTemplateId)
            .put("publisherStorageIdentity", resolved.publisherStorageIdentity)
            .put("serviceType", resolved.profile.serviceType)
            .put("verifiedProfileBody", resolved.verifiedProfileBody)
            .put(
                "trustedFrontKeyBase64",
                android.util.Base64.encodeToString(resolved.trustedKeyBytes, android.util.Base64.NO_WRAP),
            )
            .put("capabilities", resolved.capabilitiesJson)
            .put("permissions", org.json.JSONArray(resolved.verified.manifest.permissions))
            // Signed App Profile selection, so about:actr-discovery can draw the
            // graph without re-fetching the Realm.
            .put("frontPackage", resolved.profile.frontPackage)
            .put("primaryPackage", resolved.profile.primaryPackage)
            .put("verifierConfigured", resolved.profile.verifier != null)
            .put("profileSequence", resolved.profile.sequence.toString())
            .put("verifierUrl", resolved.profile.verifier?.url)
            // The accepted Verifier itself: the runtime config and
            // `verifierConfigured` must read one source, not re-parse the body.
            .put("verifier", resolved.profile.verifier?.let { verifier ->
                JSONObject()
                    .put("url", verifier.url)
                    .put("publicKey", verifier.publicKey)
                    .put("policyDigest", verifier.policyDigest)
                    .put("allowUnboundStreams", verifier.allowUnboundStreams)
            })
            .put(
                "packages",
                JSONArray().apply {
                    resolved.profile.packages.forEach { packageInfo ->
                        put(
                            JSONObject()
                                .put("reference", packageInfo.reference)
                                .put("actrType", packageInfo.actrType)
                                .apply {
                                    packageInfo.displayName?.takeIf { it.isNotEmpty() }?.let {
                                        put("displayName", it)
                                    }
                                }
                                .put(
                                    "dependencies",
                                    JSONArray().apply {
                                        packageInfo.dependencies.forEach { dependency ->
                                            put(
                                                JSONObject()
                                                    .put("alias", dependency.alias)
                                                    .put("targetPackage", dependency.targetPackage),
                                            )
                                        }
                                    },
                                ),
                        )
                    }
                },
            )
            .toString()
        val previousActive = GuestTabStore.activeTab()
        // A blank state means the user asked for a new tab, so the Realm gets
        // a fresh id instead of replacing the tab that already carries it.
        // A back/forward restore is the opposite: it owns the tab it started
        // from, so the restored Realm replaces that tab in place. Otherwise
        // the restored page would land in a second tab while the restore's
        // forward entry stays on the tab the user came from, leaving Forward
        // disabled on screen.
        val restoreTabId = pendingRestore
            ?.takeIf { it.generation == front.navigationGeneration }
            ?.tabId
        // An open tab already carrying this Realm keeps its UUID; the Realm
        // key is separate from the tab's identity.
        val openTabs = GuestTabStore.tabs()
        val existingTabId = openTabs.firstOrNull { it.realmName == resolved.realmName }?.tabId
            ?: openTabs.firstOrNull { it.address == resolved.address }?.tabId
        val targetTabId = RealmTabTargetPolicy.targetTabId(
            active = previousActive,
            realmName = resolved.realmName,
            address = resolved.address,
            restoreTabId = restoreTabId,
            existingTabId = existingTabId,
            freshTabId = { UUID.randomUUID().toString() },
        )
        val previousRegistration = previousActive?.let { frontRevisionRegistry.registration(it.tabId) }
        val previousWebTabId = currentWebTabId
        val existingTab = GuestTabStore.tabs().firstOrNull { it.tabId == targetTabId }
        val restoredScrollOffsets = GuestTabRestore.offsetsForLoad(
            existingAddress = existingTab?.address,
            existingIsLoaded = existingTab?.isLoaded ?: true,
            existingOffsets = existingTab?.scrollOffsets,
            targetAddress = resolved.address,
        )
        val frontRevision = UUID.randomUUID().toString()
        val attachmentId = UUID.randomUUID().toString()
        // Commit the tab only after its renderer attaches. A full process pool
        // must leave the previous active tab intact.
        val tab = GuestTabStore.GuestTab(
            tabId = targetTabId,
            title = resolved.displayName,
            address = resolved.address,
            realmName = resolved.realmName,
            fingerprint = resolved.publisherDomain,
            packageBytes = resolved.archiveBytes,
            profileJson = profileJson,
            frontRevision = frontRevision,
            scrollOffsets = restoredScrollOffsets ?: ScrollOffsetBook(),
        )
        latestGuestAttachRevision = frontRevision
        hideWebContent()
        showGuestSurface(
            tabId = tab.tabId,
            fingerprint = tab.fingerprint!!,
            packageBytes = tab.packageBytes!!,
            profileJson = GuestTabRestore.profileWithOffsets(profileJson, tab.scrollOffsets),
            frontRevision = frontRevision,
            attachmentId = attachmentId,
            shouldEmbed = {
                latestGuestAttachRevision == frontRevision &&
                    viewModel.isNavigationCurrent(front.navigationGeneration)
            },
            beforeCommit = {
                // The old root and its Service operations remain active while
                // the replacement is staged. Switch ownership only at commit.
                closeGuestSessions(setOf(targetTabId))
                frontRevisionRegistry.activate(targetTabId, frontRevision, attachmentId)
            },
        ) { result, errorMessage, embedded ->
            if (result != RendererAttachResult.ATTACHED &&
                pendingRestore?.generation == front.navigationGeneration
            ) {
                // The restore never completed; drop its token. The stacks
                // were never mutated, so there is nothing to roll back.
                pendingRestore = null
            }
            if (result == RendererAttachResult.ATTACHED) {
                // A confirmed background adoption updates the tab's contents,
                // but only an actual embed may replace the user's selection.
                if (latestGuestAttachRevision == frontRevision) latestGuestAttachRevision = null
                GuestTabStore.upsert(tab, activate = embedded)
                // The tab now carries the actr program name, so the resting
                // bar can name the page instead of the address.
                renderAddressBarText()
                recordNavigation(tab.tabId, tab.address, front.navigationGeneration)
                // A Realm page is a visit like a web page: the start page
                // lists the settled actr:// address by day. A background
                // adoption never reached the screen, so it records nothing.
                if (embedded) HistoryStore.record(tab.title, tab.address)
                return@showGuestSurface
            }
            if (result == RendererAttachResult.INVALIDATED) {
                val isCurrent = latestGuestAttachRevision == frontRevision &&
                    viewModel.isNavigationCurrent(front.navigationGeneration)
                val retainedPreviousTab = !embedded && previousActive != null &&
                    previousActive.tabId != tab.tabId &&
                    hasLiveCommittedRegistration(previousActive.tabId)
                if (latestGuestAttachRevision == frontRevision) latestGuestAttachRevision = null
                // A stale invalidated attempt must not close a newer
                // navigation's registration or sessions for the same tab.
                if (!isCurrent) return@showGuestSurface
                // Only the failed tab's sessions are unreliable. A different
                // displayed tab remains healthy when this attempt never embedded.
                closeGuestSessions(setOf(tab.tabId))
                val webTabStillOpen = !embedded && previousWebTabId != null &&
                    GuestTabStore.tabs().any { it.tabId == previousWebTabId }
                if (webTabStillOpen) {
                    // The invalidated open replaced a still-visible web page,
                    // which has no renderer registration to retain. Put it
                    // back instead of leaving the content area blank.
                    GuestTabStore.setActive(previousWebTabId)
                    restoreWebContent(previousWebTabId)
                }
                viewModel.displayAddress(
                    failedOpenRollbackAddress(
                        webTabStillOpen = webTabStillOpen,
                        webAddress = previousActive?.address.orEmpty(),
                        restoredGuestAddress = if (retainedPreviousTab) {
                            currentTabAddress(previousActive?.tabId)
                        } else {
                            ""
                        },
                    ),
                )
                presentError(
                    "Could Not Open Guest",
                    DiagnosticLog.failure(this, resolved.address, errorMessage ?: "The Guest renderer was invalidated"),
                )
                return@showGuestSurface
            }
            if (result == RendererAttachResult.SUPERSEDED || latestGuestAttachRevision != frontRevision ||
                !viewModel.isNavigationCurrent(front.navigationGeneration)
            ) {
                if (latestGuestAttachRevision == frontRevision) latestGuestAttachRevision = null
                closeGuestSessionIfCurrent(tab.tabId, frontRevision, attachmentId)
                restorePreviousRegistration(previousRegistration)
                return@showGuestSurface
            }
            latestGuestAttachRevision = null
            closeGuestSessionIfCurrent(tab.tabId, frontRevision, attachmentId)
            val previousRestored = restorePreviousRegistration(previousRegistration)
            // A failed guest navigation must leave the previous page on
            // screen, same as the guest-to-guest path keeps the old surface.
            restoreWebContent(previousWebTabId)
            // A restored web page keeps its own address: web tabs never
            // activate a FrontRevisionRegistry entry, so the registration
            // check cannot recognize them.
            viewModel.displayAddress(
                failedOpenRollbackAddress(
                    webTabStillOpen = previousWebTabId != null &&
                        GuestTabStore.tabs().any { it.tabId == previousWebTabId },
                    webAddress = previousActive?.address.orEmpty(),
                    restoredGuestAddress = if (previousRestored) {
                        currentTabAddress(previousActive?.tabId)
                    } else {
                        ""
                    },
                ),
            )
            presentError(
                "Could Not Open Guest",
                DiagnosticLog.failure(this, resolved.address, errorMessage ?: "The Guest could not be attached"),
            )
        }
    }

    /** The shell is white; once the window draws edge-to-edge, the status bar
     *  is the padded window background and needs dark icons to stay readable. */
    private fun configureStatusBar() {
        if (statusBarConfigured) return
        statusBarConfigured = true
        // Android 15+ draws edge-to-edge and ignores statusBarColor, so the
        // white background behind the padded status bar is what shows. Older
        // edge-to-edge windows still paint this color.
        window.statusBarColor = Color.WHITE
        WindowInsetsControllerCompat(window, window.decorView).isAppearanceLightStatusBars = true
    }

    /** Applies the window insets: the top bar starts below the status bar, and
     *  the content area above the IME/guest window. The renderer window
     *  follows the content placeholder's layout, which shrinks with the
     *  keyboard. */
    private fun configureKeyboardAvoidance() {
        ViewCompat.setOnApplyWindowInsetsListener(binding.root) { view, insets ->
            val systemBars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            val statusBar = insets.getInsets(WindowInsetsCompat.Type.statusBars())
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            // Only the keyboard pushes the content up. The system navigation
            // bar does not reserve a bottom strip: pages and the start page
            // extend behind it, so no black band sits under the content.
            // The status bar is different: an edge-to-edge window (Android 15)
            // would put the top bar under the clock and the battery, so the
            // whole shell starts below it.
            // A nonzero status bar inset is the edge-to-edge case: the bar is
            // this window's own background, not a system-painted strip.
            if (statusBar.top > 0) configureStatusBar()
            view.setPadding(
                systemBars.left,
                statusBar.top,
                systemBars.right,
                ime.bottom,
            )
            insets
        }
        // adjustResize shrinks the window instead of reporting IME insets,
        // so the content height is the keyboard signal: any drop from the
        // tallest seen height means the keyboard is covering the content.
        binding.root.addOnLayoutChangeListener { view, _, _, _, _, _, _, _, _ ->
            val height = view.height
            if (addressRootHeight == 0 || height > addressRootHeight) addressRootHeight = height
            val keyboardShowing = addressRootHeight - height > dp(120)
            val hadKeyboard = addressKeyboardVisible
            addressKeyboardVisible = keyboardShowing
            if (keyboardShowing) {
                cancelAddressKeyboardDismissalCheck()
            } else if (hadKeyboard && isEditingAddress) {
                if (GuestPresentation.useEmbeddedSurface) {
                    // Embedded path: the keyboard is not shared with a second
                    // window, so leaving editing can follow the keyboard at
                    // once.
                    exitAddressEditing()
                } else {
                    // Window focus moving between the Guest's window and the
                    // address bar makes the IME drop the keyboard for a moment
                    // before showing it again. Only a keyboard that stays down
                    // means the user dismissed it.
                    scheduleAddressKeyboardDismissalCheck()
                }
            }
        }
    }

    /** Ends address editing once the keyboard has stayed down; a keyboard
     *  that comes back before then (focus moving between windows) cancels. */
    private fun scheduleAddressKeyboardDismissalCheck() {
        if (addressKeyboardDismissalCheck != null) return
        val check = Runnable {
            addressKeyboardDismissalCheck = null
            if (isEditingAddress && addressRootHeight - binding.root.height <= dp(120)) {
                exitAddressEditing()
            }
        }
        addressKeyboardDismissalCheck = check
        binding.root.postDelayed(check, KEYBOARD_DISMISSAL_CONFIRM_MS)
    }

    private fun cancelAddressKeyboardDismissalCheck() {
        addressKeyboardDismissalCheck?.let { binding.root.removeCallbacks(it) }
        addressKeyboardDismissalCheck = null
    }

    /** Grabs a thumbnail of the visible guest for the tab overview, then runs
     *  [next] (starting the overview). PixelCopy cannot see the renderer
     *  process's embedded surface (black / ERROR_SOURCE_NO_DATA), so the
     *  renderer draws its own view hierarchy into a PNG and ships it back.
     *  A timeout keeps the overview reachable when the renderer is stuck. */
    private fun captureSnapshotThen(next: () -> Unit) {
        val tabId = displayedContentTabId
        if (tabId == null) {
            next()
            return
        }
        val proceeded = java.util.concurrent.atomic.AtomicBoolean(false)
        val proceed = {
            // Guard against the activity being gone when the delayed
            // timeout or the late renderer reply fires.
            if (proceeded.compareAndSet(false, true) && !isFinishing && !isDestroyed) next()
        }
        binding.root.postDelayed(proceed, SNAPSHOT_TIMEOUT_MS)
        if (currentWebTabId != null) {
            // The WebView lives in this process; no renderer round-trip. The
            // timeout still guards a stuck PixelCopy.
            captureWebSnapshot(tabId) {
                binding.root.removeCallbacks(proceed)
                proceed()
            }
            return
        }
        guestSurfaceController.captureSnapshot(tabId, SNAPSHOT_MAX_WIDTH) { bytes ->
            val bitmap = bytes?.let(::decodeCard)
            if (bitmap != null) {
                GuestTabStore.setSnapshot(tabId, bitmap)
            } else {
                AppLog.w(TAG) { "guest snapshot for $tabId unavailable" }
            }
            binding.root.removeCallbacks(proceed)
            proceed()
        }
    }

    /** Records a guest's last frame as its overview card when the content
     *  area moves on to another page. Fire-and-forget: the tab is already
     *  leaving the screen, so the capture never delays the incoming page. */
    private fun captureGuestCard(tabId: String) {
        guestSurfaceController.captureSnapshot(tabId, SNAPSHOT_MAX_WIDTH) { bytes ->
            val bitmap = bytes?.let(::decodeCard)
            if (bitmap != null) {
                GuestTabStore.setSnapshot(tabId, bitmap)
            } else {
                AppLog.w(TAG) { "guest card snapshot for $tabId unavailable" }
            }
        }
    }

    /** Decodes a renderer capture straight into the card's bitmap format.
     *  A card is opaque page content, so RGB_565 halves what every tab holds
     *  in memory compared with the decoder's ARGB default. */
    private fun decodeCard(bytes: ByteArray): Bitmap? =
        BitmapFactory.decodeByteArray(
            bytes,
            0,
            bytes.size,
            BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.RGB_565 },
        )

    /** The WebView renders in this process, so PixelCopy captures it directly
     *  (unlike the renderer's embedded surface). A software-Canvas draw can
     *  return blank pixels for hardware-accelerated WebView content. */
    private fun captureWebSnapshot(tabId: String, onDone: () -> Unit) {
        if (webView.width <= 0 || webView.height <= 0 || webView.visibility != View.VISIBLE ||
            !webView.isAttachedToWindow
        ) {
            onDone()
            return
        }
        runCatching {
            val bitmap = Bitmap.createBitmap(webView.width, webView.height, Bitmap.Config.ARGB_8888)
            // The Window overload copies from the window origin, so pass the
            // WebView's on-screen rect to avoid capturing the status bar.
            val location = IntArray(2)
            webView.getLocationInWindow(location)
            val rect = Rect(
                location[0], location[1],
                location[0] + webView.width, location[1] + webView.height,
            )
            PixelCopy.request(window, rect, bitmap, { result ->
                if (result == PixelCopy.SUCCESS) {
                    GuestTabStore.setSnapshot(tabId, cardThumbnail(bitmap))
                } else {
                    AppLog.w(TAG) { "web snapshot for $tabId failed: $result" }
                }
                onDone()
            }, Handler(Looper.getMainLooper()))
        }.onFailure { onDone() }
    }

    /** Captures the web tab on screen as its card, when the WebView shows it. */
    private fun captureDisplayedWebCard() {
        currentWebTabId?.let { tabId -> captureWebSnapshot(tabId) {} }
    }

    /** Turns a web capture into the bitmap the overview card draws: scaled to
     *  the card width and RGB_565, since a page snapshot is opaque. The card
     *  is a few hundred pixels wide, so keeping a full-screen ARGB bitmap per
     *  web tab would only cost memory. */
    private fun cardThumbnail(bitmap: Bitmap): Bitmap {
        val scale = minOf(1f, SNAPSHOT_MAX_WIDTH.toFloat() / bitmap.width)
        val width = (bitmap.width * scale).toInt().coerceAtLeast(1)
        val height = (bitmap.height * scale).toInt().coerceAtLeast(1)
        val card = Bitmap.createBitmap(width, height, Bitmap.Config.RGB_565)
        Canvas(card).drawBitmap(
            bitmap,
            Rect(0, 0, bitmap.width, bitmap.height),
            Rect(0, 0, width, height),
            Paint(Paint.FILTER_BITMAP_FLAG),
        )
        bitmap.recycle()
        return card
    }

    private fun configureWebView() {
        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            // Web content must never read local files or content providers.
            allowFileAccess = false
            allowContentAccess = false
        }
        webView.webViewClient = object : WebViewClient() {
            /** Only web pages may replace the document. A page that hands a
             *  custom scheme to the WebView (Baidu's baiduboxapp:// app-launch
             *  on load, weixin://, intent://) would otherwise navigate to a
             *  scheme Chromium cannot render and replace the page the user is
             *  reading with net::ERR_UNKNOWN_URL_SCHEME. Cancel those
             *  navigations instead, the way iOS WKWebView ignores schemes it
             *  cannot load. Nothing is handed to another app: launching
             *  arbitrary external handlers from page content is not a
             *  capability this shell grants. */
            override fun shouldOverrideUrlLoading(
                view: WebView,
                request: WebResourceRequest,
            ): Boolean {
                val scheme = request.url.scheme?.lowercase()
                if (scheme != null && scheme in WEB_VIEW_SCHEMES) return false
                AppLog.i(TAG) { "blocked web navigation with scheme '$scheme'" }
                return true
            }

            override fun doUpdateVisitedHistory(view: WebView, url: String?, isReload: Boolean) {
                updateWebAddress(url, isReload)
            }

            /** Keeps the tab's card current while the page is on screen. The
             *  overview only captures the tab it finds displayed, and a
             *  hidden or already replaced WebView cannot be copied, so a web
             *  tab that leaves the content area would otherwise keep no
             *  preview. Captured twice: the load event fires before some
             *  pages swap their content (example.com replaces the plain
             *  document with the localized one), and the host gets no
             *  callback for that, so the settled frame is captured again
             *  once the page has had time to change. */
            override fun onPageFinished(view: WebView, url: String?) {
                view.post { captureDisplayedWebCard() }
                view.postDelayed({ captureDisplayedWebCard() }, WEB_CARD_SETTLE_MS)
            }
        }
        webView.webChromeClient = object : WebChromeClient() {
            override fun onReceivedTitle(view: WebView, title: String?) {
                val tabId = currentWebTabId ?: return
                if (title.isNullOrBlank()) return
                GuestTabStore.updateTitle(tabId, title)
                // The visit was already recorded in doUpdateVisitedHistory;
                // only refresh the history title in place, without inserting
                // another browser_history_visits event.
                view.url?.let { url -> HistoryStore.updateTitle(title, url) }
                // The resting bar names the page; the title usually arrives
                // after the address, so repaint it here.
                renderAddressBarText()
            }
        }
    }

    private fun loadWebPage(navigation: WebNavigation) {
        if (!viewModel.isNavigationCurrent(navigation.navigationGeneration)) return
        hideStartPage()
        val url = navigation.url
        // macOS navigateCurrentTab parity: a web address converts the current
        // tab in place, whatever it showed before. A guest tab is torn down
        // and replaced (keeping its ID and position); an existing web tab just
        // navigates. Only the blank state opens a fresh tab.
        val active = GuestTabStore.activeTab()
        val isWebTab = active != null && AddressEntry.parse(active.address) is AddressEntry.Web
        val tabId = active?.tabId ?: WEB_TAB_PREFIX + UUID.randomUUID().toString()
        if (active != null && !isWebTab) {
            rendererPool.closeTab(active.tabId)
            closeGuestSessions(setOf(active.tabId))
        }
        GuestTabStore.upsert(
            GuestTabStore.GuestTab(
                tabId = tabId,
                title = active?.takeIf { isWebTab }?.title ?: webTabTitle(url),
                address = url,
                fingerprint = null,
                packageBytes = null,
                profileJson = null,
            ),
        )
        // A web tab carries no package bytes, so it is never "loaded" in the
        // store's sense: tab switches and session restores re-resolve its
        // address through this same path, which reloads the page.
        val previousWebTabId = currentWebTabId
        val history = historyFor(tabId)
        val isRestore = pendingRestore?.generation == navigation.navigationGeneration
        // Returning to a saved web stretch restores its full back/forward
        // list (including WebView-only entries) instead of a bare reload.
        val stateToRestore = history.webViewState?.takeIf {
            history.webViewStateUrl == url && (isRestore || previousWebTabId != tabId)
        }
        // Save the outgoing tab independently of the incoming tab's snapshot,
        // or the outgoing tab's in-page history is lost.
        if (previousWebTabId != null && previousWebTabId != tabId) {
            saveWebViewState(previousWebTabId)
        }
        guestSurfaceController.showBlank()
        currentWebTabId = tabId
        // The tab exists with its site name, so the bar can name the page
        // while the document loads; onReceivedTitle refines it later.
        renderAddressBarText()
        // This WebView change is shell-driven, not an in-page branch.
        webHistoryTraversal = true
        if (stateToRestore != null || isRestore || previousWebTabId != tabId) {
            // Every history-owner change starts from a fresh WebView:
            // clearHistory() keeps the last committed entry, which would
            // otherwise leak the previous tab's page into this tab's back
            // stack. Restoring into a fresh WebView also keeps the snapshot
            // index correct.
            recreateWebView()
        }
        if (stateToRestore != null) {
            if (webView.restoreState(stateToRestore) == null) {
                // The snapshot was unusable; fall back to a plain load.
                webView.loadUrl(url)
            }
            history.webViewState = null
            history.webViewStateUrl = null
        } else {
            webView.loadUrl(url)
        }
        webView.visibility = View.VISIBLE
        recordNavigation(tabId, url, navigation.navigationGeneration)
    }

    /** Routes built-in about: pages. StartPage shows a fresh blank tab (empty
     *  address bar, matching Windows/macOS New Tab); library pages mount the
     *  shared RN LibraryPage inside the :rendererN process. */
    private fun loadSystemPage(navigation: SystemPageNavigation) {
        if (!viewModel.isNavigationCurrent(navigation.navigationGeneration)) return
        val page = navigation.page
        if (page == SystemPage.StartPage) {
            pendingRestore = null
            hideWebContent()
            guestSurfaceController.showBlank()
            GuestTabStore.setActive(null)
            viewModel.displayAddress("")
            binding.etAddress.requestFocus()
            updateNavButtons()
            return
        }
        lifecycleScope.launch {
            val profileJson = try {
                buildSystemPageProfile(page)
            } catch (e: Exception) {
                AppLog.e(TAG, e) { "failed to load system page data for ${page.aboutUrl}" }
                if (viewModel.isNavigationCurrent(navigation.navigationGeneration)) {
                    presentError("Could Not Load Page", e.message ?: "The system page could not be loaded.")
                }
                return@launch
            }
            attachSystemPage(page, navigation.address, profileJson, navigation.navigationGeneration)
        }
    }

    private fun attachSystemPage(
        page: SystemPage,
        address: String,
        profileJson: String,
        navigationGeneration: Int,
    ) {
        if (!viewModel.isNavigationCurrent(navigationGeneration)) return
        val tabId = page.tabId
        val previousRegistration = frontRevisionRegistry.registration(tabId)
        hideWebContent()
        val frontRevision = UUID.randomUUID().toString()
        val attachmentId = UUID.randomUUID().toString()
        latestGuestAttachRevision = frontRevision
        showGuestSurface(
            tabId = tabId,
            fingerprint = SystemPage.SYSTEM_PAGE_FINGERPRINT,
            packageBytes = null,
            profileJson = profileJson,
            frontRevision = frontRevision,
            attachmentId = attachmentId,
            reuseLoaded = false,
            isSystemPage = true,
            shouldEmbed = {
                latestGuestAttachRevision == frontRevision &&
                    viewModel.isNavigationCurrent(navigationGeneration)
            },
            beforeCommit = {
                frontRevisionRegistry.activate(tabId, frontRevision, attachmentId)
            },
        ) { result, errorMessage, _ ->
            if (result != RendererAttachResult.ATTACHED && latestGuestAttachRevision == frontRevision) {
                latestGuestAttachRevision = null
            }
            if (result == RendererAttachResult.SUPERSEDED ||
                !viewModel.isNavigationCurrent(navigationGeneration)
            ) {
                if (latestGuestAttachRevision == frontRevision) latestGuestAttachRevision = null
                frontRevisionRegistry.closeAttachmentIfCurrent(tabId, frontRevision, attachmentId)
                return@showGuestSurface
            }
            latestGuestAttachRevision = null
            if (result == RendererAttachResult.ATTACHED) {
                GuestTabStore.upsert(
                    GuestTabStore.GuestTab(
                        tabId = tabId,
                        title = page.title,
                        address = address,
                        fingerprint = SystemPage.SYSTEM_PAGE_FINGERPRINT,
                        packageBytes = null,
                        profileJson = null,
                        frontRevision = frontRevision,
                    ),
                )
                // The tab now carries the page title, so the resting bar can
                // name the page instead of its about: address.
                renderAddressBarText()
                recordNavigation(tabId, address, navigationGeneration)
            } else {
                frontRevisionRegistry.closeAttachmentIfCurrent(tabId, frontRevision, attachmentId)
                restorePreviousRegistration(previousRegistration)
                presentError("Could Not Open Page", errorMessage ?: "The system page could not be displayed.")
            }
        }
    }

    private suspend fun refreshSystemPage(tabId: String) {
        if (GuestTabStore.activeTabId != tabId || guestSurfaceController.showingTabId != tabId) return
        val page = SystemPage.entries.firstOrNull { it.tabId == tabId } ?: return
        // A Discovery page keeps the source tab in its address; a refresh must
        // not drop it or the page forgets what it was opened for.
        val address = GuestTabStore.tabs().firstOrNull { it.tabId == tabId }?.address ?: page.aboutUrl
        val profileJson = buildSystemPageProfile(page)
        attachSystemPage(page, address, profileJson, viewModel.currentGeneration())
    }

    /** Mirrors macOS LibraryTabData.configuration: timestamps in milliseconds,
     *  history item IDs keyed by address, and 200-item pages. */
    private suspend fun buildSystemPageProfile(page: SystemPage): String {
        val root = JSONObject()
            .put("systemAppType", page.appType)
            .put("address", page.aboutUrl)
        when (page) {
            SystemPage.History -> {
                // One list for both the start page and this page: local
                // Realm rows plus the synced web table, newest first.
                HistoryStore.refresh()
                val all = HistoryStore.all()
                val pageCount = maxOf(1, (all.size + HISTORY_PAGE_SIZE - 1) / HISTORY_PAGE_SIZE)
                val index = (historyPageIndices[page.tabId] ?: 0).coerceIn(0, pageCount - 1)
                historyPageIndices[page.tabId] = index
                val slice = all.drop(index * HISTORY_PAGE_SIZE).take(HISTORY_PAGE_SIZE)
                root.put(
                    "historyItems",
                    JSONArray().apply {
                        slice.forEach { item: HistoryStore.Entry ->
                            put(
                                JSONObject()
                                    .put("id", item.address)
                                    .put("title", item.title)
                                    .put("appURL", item.address)
                                    .put("visitTime", item.visitedAt),
                            )
                        }
                    },
                )
                root.put("historyPage", JSONObject().put("index", index).put("count", pageCount))
            }
            SystemPage.Bookmarks -> {
                val items = mergedBookmarks()
                root.put(
                    "bookmarks",
                    JSONArray().apply {
                        items.forEach { item ->
                            put(
                                JSONObject()
                                    .put("id", item.id)
                                    .put("title", item.title)
                                    .put("appURL", item.address)
                                    .put("createdAt", item.createdAtUnixSeconds * 1000),
                            )
                        }
                    },
                )
            }
            else -> Unit
        }
        return root.toString()
    }

    /** Shared browser bookmarks plus app-local Realm bookmarks, newest first —
     *  one list for the Library page, its rows, and the star reconciliation. */
    private suspend fun mergedBookmarks(): List<BrowserBookmarkItem> {
        val local = appBookmarkRepository.loadAll().map { item ->
            BrowserBookmarkItem(
                id = item.id,
                title = item.title,
                address = item.address,
                createdAtUnixSeconds = item.createdAtUnixSeconds,
            )
        }
        return (browserDataRepository.loadBookmarks() + local)
            .sortedByDescending { it.createdAtUnixSeconds }
    }

    /** Replaces the shared WebView with a fresh instance, the only reliable
     *  target for [WebView.restoreState]. */
    private fun recreateWebView() {
        binding.flGuestContent.removeView(webView)
        webView.destroy()
        webView = WebView(this)
        binding.flGuestContent.addView(
            webView,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        configureWebView()
    }

    /** Snapshots the WebView's back/forward list into a tab's history before
     *  the shared WebView is repurposed, so WebView-only entries (in-page
     *  links, SPA pushState) survive web/guest boundaries and tab switches. */
    private fun saveWebViewState(tabId: String) {
        // Saving must never recreate the history of a closed tab.
        if (GuestTabStore.tabs().none { it.tabId == tabId }) return
        val state = Bundle()
        webView.saveState(state)
        val history = historyFor(tabId)
        history.webViewState = state
        history.webViewStateUrl = webView.url
    }

    /** Tracks redirects and in-page history (including SPA pushState) so the
     *  bar and the tab always name the page actually on screen. Records one
     *  visit per navigation here, covering same-document pushState changes
     *  that never reach onPageFinished; onReceivedTitle later refreshes the
     *  history page title in place. */
    private fun updateWebAddress(url: String?, isReload: Boolean) {
        val tabId = currentWebTabId ?: return
        if (url.isNullOrEmpty()) return
        if (!webHistoryTraversal && !isReload) {
            // A new in-page branch (link, redirect, SPA pushState) discards
            // the shell's forward entries; history traversals, reloads, and
            // shell-driven loads keep them.
            historyFor(tabId).forwardStack.clear()
        }
        webHistoryTraversal = false
        // The address is the navigation source of truth, not the edit buffer:
        // keep it current even while the user edits. The resting bar never
        // overwrites a focused field, so this cannot clobber typing.
        viewModel.displayAddress(url)
        // In-page history (links, SPA pushState) moves within the tab's
        // current entry; it never touches the tab's stacks.
        historyFor(tabId).currentAddress = url
        if (url.startsWith("http://") || url.startsWith("https://")) {
            val title = webView.title?.takeIf { it.isNotBlank() } ?: webTabTitle(url)
            // A reload records no visit in the synced table.
            HistoryStore.record(title, url, shared = !isReload)
        }
        updateNavButtons()
        if (GuestTabStore.activeTabId == tabId) {
            val tab = GuestTabStore.tabs().firstOrNull { it.tabId == tabId }
            if (tab != null && tab.address != url) {
                GuestTabStore.upsert(
                    GuestTabStore.GuestTab(
                        tabId = tabId,
                        title = tab.title,
                        address = url,
                        fingerprint = null,
                        packageBytes = null,
                        profileJson = null,
                    ),
                )
            }
            // The tab now carries the displayed address, so the resting bar
            // can name the page instead of the URL.
            renderAddressBarText()
        }
    }

    /** Puts a previously shown web tab back on screen after a guest
     *  navigation failed. The WebView still holds the page; only the
     *  visibility flip is needed. */
    private fun restoreWebContent(tabId: String?) {
        if (tabId == null) return
        if (GuestTabStore.activeTabId != tabId) return
        if (GuestTabStore.tabs().none { it.tabId == tabId }) return
        hideStartPage()
        currentWebTabId = tabId
        webView.visibility = View.VISIBLE
        updateNavButtons()
    }

    private fun webTabTitle(url: String): String =
        Uri.parse(url).host?.takeIf { it.isNotEmpty() } ?: url

    /** Hides the WebView when a guest or a blank tab takes over the content
     *  area. Loading deliberately continues in the background so a page that
     *  is restored by [restoreWebContent] is never left half-loaded. Hiding
     *  never discards the outgoing stretch: its WebView history is saved
     *  first so returning to this tab can restore it. */
    private fun hideWebContent() {
        currentWebTabId?.let(::saveWebViewState)
        currentWebTabId = null
        webView.visibility = View.GONE
    }

    override fun onResume() {
        super.onResume()
        webView.onResume()
        guestFileImporter.showVideosFor(guestSurfaceController.showingTabId)
        // Only reconcile after a trip to the tab overview: on a plain launch
        // the store is empty and applying it would blank the fresh tab.
        if (awaitingOverviewResult) {
            awaitingOverviewResult = false
            applyOverviewChanges()
        }
        // Polling stops on pause; the badge resumes with the Verifier verdict.
        syncAssurance()
    }

    override fun onPostResume() {
        super.onPostResume()
        // The lifecycle registry reaches RESUMED only after onResume has
        // returned, so the silent renderer reload belongs here, where the
        // activity is definitely resumed.
        resumeReclaimedTabs(isResumed = true)
    }

    /** Applies what the tab overview changed while this activity was stopped:
     *  renderer teardown for closed tabs, an open request from the favorites
     *  grid, then showing whichever tab the store says is active (or a blank
     *  content area for a fresh tab). */
    private fun applyOverviewChanges() {
        if (GuestTabStore.selectionVersion == overviewSelectionVersion) return
        viewModel.invalidateNavigation()
        // A tab selection supersedes any in-flight history restore.
        pendingRestore = null
        latestGuestAttachRevision = null
        GuestTabStore.pendingRendererClose.toList().forEach { tabId ->
            GuestTabStore.pendingRendererClose.remove(tabId)
            histories.remove(tabId)
            rendererPool.closeTab(tabId)
        }
        val startPageSection = GuestTabStore.takeStartPageRequest()
        if (startPageSection != null) {
            showStartPage()
            when (startPageSection) {
                GuestTabStore.StartPageSection.FAVORITES -> startPageView.showFavorites()
                GuestTabStore.StartPageSection.HISTORY -> startPageView.showHistory()
            }
            return
        }
        val openNewTabAddress = GuestTabStore.takeOpenInNewTabRequest()
        if (openNewTabAddress != null) {
            GuestTabStore.setActive(null)
            submitNavigation(openNewTabAddress)
            return
        }
        val openAddress = GuestTabStore.takeOpenRequest()
        if (openAddress != null) {
            val openTab = GuestTabStore.tabs().firstOrNull { it.address == openAddress }
            if (openTab != null && AddressEntry.parse(openTab.address) is AddressEntry.Web) {
                // Web tabs are never "loaded", so activation must precede
                // submit: loadWebPage converts the active tab in place, and
                // without this the reload would replace an unrelated tab and
                // duplicate the favorite's tab. Unloaded guest tabs keep the
                // old flow — loadVerifiedFront activates them on success, and
                // its failure rollback needs previousActive to stay the tab
                // actually on screen.
                GuestTabStore.setActive(openTab.tabId)
            }
            if (openTab == null || !openTab.isLoaded) {
                // Not open yet (or content dropped): navigate like an address
                // submission, which creates/switches the tab once resolved.
                submitNavigation(openAddress)
                if (openTab != null) {
                    // Reloading an already-open tab is a tab selection, not a
                    // new navigation: keep its back/forward stacks intact.
                    tabReloadGeneration = viewModel.currentGeneration()
                }
                return
            }
            GuestTabStore.setActive(openTab.tabId)
        }
        val resume = HomeContentResumePolicy.resolve(
            active = GuestTabStore.activeTab(),
            displayedTabId = displayedContentTabId,
        )
        // The start page overlay paints above the content stack, so a tab
        // taking over the area must dismiss it first.
        if (HomeContentResumePolicy.dismissesStartPage(resume)) hideStartPage()
        when (resume) {
            HomeContentResume.Keep -> {}
            HomeContentResume.StartPage -> showStartPage()
            is HomeContentResume.ShowLoadedGuest -> {
                val active = resume.tab
                val attachmentId = UUID.randomUUID().toString()
                val navigationGeneration = viewModel.navigationGeneration
                // The rejected-switch rollback below may need to put this
                // web page back; capture it before hideWebContent clears it.
                val outgoingWebTabId = currentWebTabId
                hideWebContent()
                showGuestSurface(
                    tabId = active.tabId,
                    fingerprint = active.fingerprint!!,
                    packageBytes = active.packageBytes!!,
                    profileJson = profileWithScrollOffsets(active),
                    frontRevision = active.frontRevision!!,
                    attachmentId = attachmentId,
                    // The renderer still holds this tab's guest when the slot
                    // survived; reuseLoaded keeps that state instead of
                    // reloading the package.
                    reuseLoaded = true,
                    beforeCommit = {
                        frontRevisionRegistry.activate(
                            active.tabId,
                            active.frontRevision!!,
                            attachmentId,
                        )
                    },
                    onComplete = { result, _, _ ->
                        updateNavButtons()
                        if (result == RendererAttachResult.ATTACHED ||
                            guestSurfaceController.hasPendingGuest ||
                            GuestTabStore.activeTabId != active.tabId ||
                            latestGuestAttachRevision != null ||
                            !viewModel.isNavigationCurrent(navigationGeneration)
                        ) {
                            return@showGuestSurface
                        }
                        // The cache request was rejected. Reconcile the
                        // overview selection with the surface that actually
                        // remains visible unless a newer navigation owns it.
                        val visibleTabId = guestSurfaceController.showingTabId
                        when {
                            visibleTabId != null && visibleTabId != active.tabId -> {
                                GuestTabStore.setActive(visibleTabId)
                                viewModel.displayAddress(currentTabAddress(visibleTabId))
                            }
                            visibleTabId != null -> {
                                viewModel.displayAddress(currentTabAddress(visibleTabId))
                            }
                            outgoingWebTabId != null &&
                                GuestTabStore.tabs().any { it.tabId == outgoingWebTabId } -> {
                                // The rejected switch hid a still-open web
                                // tab that has no guest surface to reveal.
                                GuestTabStore.setActive(outgoingWebTabId)
                                restoreWebContent(outgoingWebTabId)
                                viewModel.displayAddress(currentTabAddress(outgoingWebTabId))
                            }
                            else -> viewModel.displayAddress("")
                        }
                    },
                )
                viewModel.displayAddress(active.address)
                syncCurrentEntry(active.tabId, active.address)
            }
            is HomeContentResume.Navigate -> {
                // A tab restored from disk has no package yet: re-resolve
                // its address through the verified navigation path.
                submitNavigation(resume.address)
                tabReloadGeneration = viewModel.currentGeneration()
            }
        }
    }

    override fun onPause() {
        dismissPageMenu()
        // The badge's Verifier polling only runs while the bar is on screen.
        assurancePoll?.cancel()
        assurancePoll = null
        assuranceExpiry?.cancel()
        assuranceExpiry = null
        assuranceTabId = null
        assuranceFrontRevision = null
        guestFileImporter.showVideosFor(null)
        webView.onPause()
        super.onPause()
    }

    override fun onDestroy() {
        dismissPageMenu()
        HistoryStore.onChanged = null
        latestGuestAttachRevision = null
        reclaimedTabs.clear()
        lastSilentReloadAtMs.clear()
        binding.flGuestContent.removeView(webView)
        webView.destroy()
        guestFileExporter.close()
        permissionController.dispose()
        realmServiceInvoker.close()
        frontRevisionRegistry.clear()
        guestFileImporter.close()
        guestSpeech.close()
        guestTts.close()
        guestStorage.close()
        inviteDialog?.dismiss()
        inviteDialog = null
        errorDialog?.dismiss()
        errorDialog = null
        rendererPool.shutdown()
        super.onDestroy()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        // The menu window is sized and placed for the configuration it opened
        // in. The manifest keeps this activity through resizes and UI-mode
        // changes, so its fixed width and top margin can leave the card
        // off-screen while its transparent overlay still takes touches.
        // Close it; the next open measures the address bar again.
        dismissPageMenu()
    }

    private fun hasLiveCommittedRegistration(tabId: String): Boolean {
        val current = frontRevisionRegistry.registration(tabId) ?: return false
        return rendererPool.isCommittedOwner(tabId, current.frontRevision, current.attachmentId)
    }

    private fun currentTabAddress(tabId: String?): String =
        GuestTabStore.tabs().firstOrNull { it.tabId == tabId }?.address.orEmpty()

    private fun restorePreviousRegistration(registration: FrontRevisionRegistry.Registration?): Boolean {
        registration ?: return false
        if (GuestTabStore.tabs().none { it.tabId == registration.tabId }) return false
        if (hasLiveCommittedRegistration(registration.tabId)) {
            // An in-place adoption may have advanced the previous tab's owner
            // while this navigation was pending. That live revision is valid.
            return true
        }
        if (!rendererPool.isCommittedOwner(
                registration.tabId,
                registration.frontRevision,
                registration.attachmentId,
            )
        ) {
            return false
        }
        frontRevisionRegistry.restoreIfAbsent(registration)
        return frontRevisionRegistry.registration(registration.tabId) == registration
    }

    /** A revision may use Host capabilities while it is the tab's active
     *  registration or still pending publication. A committed candidate
     *  starts its Guest before adoption, so its startup requests carry a
     *  revision the Home registry has not activated yet. */
    private fun isFrontRevisionLive(tabId: String, frontRevision: String): Boolean =
        frontRevisionRegistry.isCurrent(tabId, frontRevision) ||
            rendererPool.isRevisionLiveOrPending(tabId, frontRevision)

    private fun closeInvalidatedGuestSession(attachment: RendererTabAttachment) {
        if (::guestSurfaceController.isInitialized) {
            guestSurfaceController.invalidateOwner(
                attachment.tabId,
                attachment.frontRevision,
                attachment.attachmentId,
            )
        }
        // The renderer owner is gone. Only its exact registration may be
        // cleared; a newer navigation or cached reattach must stay intact.
        if (!frontRevisionRegistry.closeAttachmentIfCurrent(
                attachment.tabId,
                attachment.frontRevision,
                attachment.attachmentId,
            )
        ) {
            return
        }
        closeGuestSessions(setOf(attachment.tabId))
    }

    private fun closeGuestSessionIfCurrent(tabId: String, frontRevision: String, attachmentId: String) {
        // Both checks are attachment-scoped so a stale completion cannot close
        // a cached reattach that happens to reuse the same Front revision.
        rendererPool.closeTabIfAttachment(tabId, frontRevision, attachmentId)
        if (!frontRevisionRegistry.closeAttachmentIfCurrent(tabId, frontRevision, attachmentId)) return
        closeGuestSessions(setOf(tabId))
    }

    private fun closeGuestSessions(tabIds: Set<String>) {
        realmServiceInvoker.closeTabs(tabIds)
        realmDiscovery.closeTabs(tabIds)
        frontRevisionRegistry.closeTabs(tabIds)
        tabIds.forEach { tabId ->
            reclaimedTabs.remove(tabId)
            guestFileExporter.closeTab(tabId)
            guestFileImporter.closeTab(tabId)
            guestSpeech.closeTab(tabId)
            guestTts.closeTab(tabId)
            permissionController.clearTab(tabId)
        }
    }

    /** Loaded Realm Front tabs about:actr-discovery may inspect, in tab order. */
    private fun discoverySources(): List<RealmDiscoverySession.Source> =
        GuestTabStore.tabs().mapNotNull(::discoverySource)

    /** The Discovery view of one loaded tab, or null when its Front data is incomplete. */
    private fun discoverySource(tab: GuestTabStore.GuestTab): RealmDiscoverySession.Source? {
        val profileJson = tab.profileJson ?: return null
        val bindingId = tab.frontRevision ?: return null
        val packageBytes = tab.packageBytes ?: return null
        val profile = runCatching { JSONObject(profileJson) }.getOrNull() ?: return null
        val realm = profile.optString("realmName")
        val packages = profile.optJSONArray("packages") ?: return null
        if (realm.isEmpty()) return null
        return RealmDiscoverySession.Source(
            tabId = tab.tabId,
            bindingId = bindingId,
            title = tab.title,
            realm = realm,
            frontPackage = profile.optString("frontPackage"),
            primaryPackage = profile.optString("primaryPackage"),
            packages = (0 until packages.length()).mapNotNull { index ->
                packages.optJSONObject(index)?.let { packageInfo ->
                    val dependencies = packageInfo.optJSONArray("dependencies") ?: JSONArray()
                    RealmDiscoverySession.Package(
                        reference = packageInfo.optString("reference"),
                        actrType = packageInfo.optString("actrType"),
                        displayName = packageInfo.optString("displayName").takeIf { it.isNotEmpty() },
                        dependencies = (0 until dependencies.length()).mapNotNull { dependencyIndex ->
                            dependencies.optJSONObject(dependencyIndex)?.let { dependency ->
                                RealmDiscoverySession.Dependency(
                                    alias = dependency.optString("alias"),
                                    targetPackage = dependency.optString("targetPackage"),
                                )
                            }
                        },
                    )
                }
            },
            verifierConfigured = profile.optBoolean("verifierConfigured"),
            profileJson = profileJson,
            packageBytes = packageBytes,
            activeEdges = realmServiceInvoker.topology(tab.tabId, bindingId, profileJson)?.edges(),
        )
    }

    /** Candidate Actr ids for [actrType]; a missing route is an empty lookup. */
    private suspend fun candidatesOf(
        endpoint: RealmServiceInvoker.DiscoveryEndpoint,
        actrType: String,
    ): List<RealmDiscoverySession.Candidate> =
        try {
            endpoint.discoverProfileCandidates(actrType).map {
                RealmDiscoverySession.Candidate(it.serialNumber, it.realm)
            }
        } catch (e: ActrException.NotFound) {
            emptyList()
        }

    /** Opens (or reuses) the source tab's live Front/Service connection. */
    private suspend fun connectDiscoverySource(
        source: RealmDiscoverySession.Source,
    ): RealmDiscoverySession.Endpoint {
        val endpoint = realmServiceInvoker.discoveryEndpoint(
            tabId = source.tabId,
            frontRevision = source.bindingId,
            profileJson = source.profileJson,
            packageBytes = source.packageBytes,
        )
        return RealmDiscoverySession.Endpoint(
            frontId = endpoint.frontId,
            serviceId = endpoint.serviceId,
            kind = endpoint.kind,
            discoverCandidates = { actrType -> candidatesOf(endpoint, actrType) },
            applicationAssurance = { frontId, serviceId, dependencyIds ->
                endpoint.applicationAssurance(frontId, serviceId, dependencyIds).let {
                    RealmDiscoverySession.AssuranceResult(it.valueJson, it.unavailableCode)
                }
            },
            assuranceDetail = { frontId, serviceId, actrId, digest ->
                endpoint.profileAssuranceDetail(frontId, serviceId, actrId, digest).let {
                    RealmDiscoverySession.AssuranceResult(it.valueJson, it.unavailableCode)
                }
            },
        )
    }

    private fun performEffect(effect: HomeEffect) {
        when (effect) {
            is HomeEffect.ShowError -> {
                // Only a navigation failure finishes a restore; input
                // validation errors (null generation) leave it running.
                if (effect.navigationGeneration != null &&
                    pendingRestore?.generation == effect.navigationGeneration
                ) {
                    pendingRestore = null
                }
                val message = effect.technicalFailureAddress?.let {
                    DiagnosticLog.failure(this, it, effect.content.message, "ACTR_OPEN_FAILED")
                } ?: effect.content.message
                presentError(effect.content.title, message)
            }
            is HomeEffect.ShowInvitePrompt -> {
                inviteBelongsToRestore = pendingRestore?.generation == effect.navigationGeneration
                promptInviteCode(effect.address, effect.domain)
            }
        }
    }

    /**
     * The invite-code sheet (macOS InviteCodeRedeemSheet): shows the source
     * domain (trust root) and target address, takes the invite code, and on
     * Redeem re-runs the whole navigation with the code as an explicit invite.
     */
    private fun promptInviteCode(address: String, domain: String) {
        if (isFinishing || isDestroyed) return
        inviteDialog?.dismiss()

        val padding = TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP, 20f, resources.displayMetrics,
        ).toInt()
        // macOS uses system semantic colors (default / .secondary); resolve
        // theme attributes through obtainStyledAttributes, which follows the
        // full attribute chain to the final color in both light and dark mode.
        fun themeColor(attr: Int): Int {
            val a = obtainStyledAttributes(intArrayOf(attr))
            return try {
                a.getColor(0, Color.BLACK)
            } finally {
                a.recycle()
            }
        }
        val secondaryText = themeColor(android.R.attr.textColorSecondary)
        fun label(text: String) = TextView(this).apply {
            this.text = text
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setTextColor(secondaryText)
        }
        // Body text keeps the TextView default (theme textColorPrimary) so it
        // can never end up invisible against the dialog background.
        fun value(text: String, mono: Boolean = false) = TextView(this).apply {
            this.text = text
            setTextSize(TypedValue.COMPLEX_UNIT_SP, if (mono) 12f else 16f)
            if (mono) typeface = android.graphics.Typeface.MONOSPACE
            setTextIsSelectable(true)
        }
        val input = EditText(this).apply {
            hint = "Enter invite code"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            typeface = android.graphics.Typeface.MONOSPACE
        }
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(padding, padding / 2, padding, 0)
            addView(label("Source Domain"))
            addView(value(domain.ifEmpty { "unknown" }))
            addView(label("Target Address").apply { setPadding(0, padding / 2, 0, 0) })
            addView(value(address, mono = true))
            addView(label("Invite Code").apply { setPadding(0, padding / 2, 0, 0) })
            addView(
                input,
                ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT),
            )
            addView(TextView(this@HomeActivity).apply {
                text = "Opening this address requires an invite code. After you choose " +
                    "Redeem, Actrium verifies the invite and continues opening."
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                setTextColor(secondaryText)
                setPadding(0, padding / 2, 0, 0)
            })
        }
        val dialog = AlertDialog.Builder(this)
            .setTitle("Invite Code Redemption")
            .setView(container)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Redeem", null)
            .create()
        dialog.setOnShowListener {
            // Keep the dialog open when the code is empty (macOS disables Redeem).
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val code = input.text.toString().trim()
                if (code.isEmpty()) return@setOnClickListener
                val wasRestore = inviteBelongsToRestore
                inviteBelongsToRestore = false
                dialog.dismiss()
                viewModel.redeemInvite(address, code)
                if (wasRestore) {
                    // The redemption re-runs the restore's navigation under a
                    // new generation; transfer the token so completion still
                    // commits the restore instead of a fresh navigation.
                    pendingRestore = pendingRestore?.copy(generation = viewModel.currentGeneration())
                }
            }
        }
        dialog.setOnDismissListener {
            if (inviteBelongsToRestore) {
                // The invite was dismissed without redeeming: the restore
                // failed, so abandon its token and leave the stacks untouched.
                pendingRestore = null
            }
            inviteBelongsToRestore = false
            inviteDialog = null
        }
        inviteDialog = dialog
        dialog.show()
    }

    /** Modal error alert (macOS presentRealmLinkMessage): the content area
     *  is never used for errors. Single instance: a newer error replaces the
     *  one on screen instead of stacking. */
    private fun presentError(title: String, message: String) {
        if (isFinishing || isDestroyed) return
        errorDialog?.dismiss()
        val dialog = AlertDialog.Builder(this)
            .setTitle(title)
            .setMessage(message)
            .setPositiveButton("OK", null)
            .create()
        dialog.setOnDismissListener { if (errorDialog === dialog) errorDialog = null }
        errorDialog = dialog
        dialog.show()
    }

    /** Address-bar star (macOS bookmark toggle): adds the current address to
     *  favorites, or removes it when already favorited. */
    /** The title of the tab at this address when it is open, else the
     *  address itself (macOS falls back to a placeholder). */
    private fun favoriteTitle(address: String): String =
        GuestTabStore.tabs().firstOrNull { it.address == address }?.title ?: address

    // MARK: - Address bar modes (start page / resting / editing)

    private fun isStartPageVisible(): Boolean = startPageView.visibility == View.VISIBLE

    /** Shows the new-tab start page (favorites / history) over the blank
     *  content area. */
    private fun showStartPage() {
        hideWebContent()
        guestSurfaceController.showBlank()
        viewModel.displayAddress("")
        binding.etAddress.clearFocus()
        startPageView.refresh()
        startPageView.visibility = View.VISIBLE
        navAreaExpanded = false
        updateNavButtons()
        updateAddressBarMode()
        // Pick up visits other devices synced into the shared table.
        lifecycleScope.launch { HistoryStore.refresh() }
    }

    private fun hideStartPage() {
        if (startPageView.visibility != View.VISIBLE) return
        startPageView.visibility = View.GONE
        updateAddressBarMode()
    }

    /** The tab owning the content area, whatever is showing it. */
    private fun displayedTab(): GuestTabStore.GuestTab? =
        displayedContentTabId?.let { tabId -> GuestTabStore.tabs().firstOrNull { it.tabId == tabId } }

    /** The badge verdict for the tab on screen, with its cached Verifier answer. */
    private fun displayedSecurityState(): TabSecurityState? {
        val tab = displayedTab() ?: return null
        if (isStartPageVisible() || !TabSecurityPolicy.showsAddressSecurity(tab.address, tab.isLoaded)) return null
        val assurance = assuranceVerdicts[tab.tabId]
            ?.takeIf { it.frontRevision == tab.frontRevision }
            ?.assurance
            ?.stateAt(System.currentTimeMillis())
        return TabSecurityPolicy.state(tab.address, assurance)
    }

    /** Symbol, label and colors for one verdict (macOS badge labels + colors). */
    private class SecurityStyle(
        val symbol: String?,
        val label: String,
        val badgeText: Int,
        val badgeFill: Int,
        val accent: Int,
        val description: String,
    )

    private fun securityStyle(state: TabSecurityState): SecurityStyle = when (state) {
        TabSecurityState.Trusted -> SecurityStyle(
            symbol = "✓",
            label = "Sealed",
            badgeText = Color.WHITE,
            badgeFill = Color.parseColor("#09603E"),
            accent = Color.parseColor("#09603E"),
            description = "Secure connection",
        )
        TabSecurityState.Fair -> SecurityStyle(
            symbol = "*",
            label = "Accepted",
            badgeText = Color.parseColor("#93D629"),
            badgeFill = Color.parseColor("#1C93D629"),
            accent = Color.parseColor("#93D629"),
            description = "Secure connection with insecure content",
        )
        TabSecurityState.Warning -> SecurityStyle(
            symbol = "!",
            label = "Broken",
            badgeText = Color.parseColor("#D92E2E"),
            badgeFill = Color.parseColor("#1CD92E2E"),
            accent = Color.parseColor("#D92E2E"),
            description = "Not secure: plain HTTP",
        )
        TabSecurityState.Danger -> SecurityStyle(
            symbol = "!",
            label = "Danger",
            badgeText = Color.parseColor("#D92E2E"),
            badgeFill = Color.parseColor("#1CD92E2E"),
            accent = Color.parseColor("#D92E2E"),
            description = "Danger",
        )
        TabSecurityState.Unavailable -> SecurityStyle(
            symbol = null,
            label = "Unavailable",
            badgeText = Color.parseColor("#8E8E93"),
            badgeFill = Color.parseColor("#1C8E8E93"),
            accent = Color.parseColor("#8E8E93"),
            description = "Unavailable",
        )
        TabSecurityState.Unknown -> SecurityStyle(
            symbol = null,
            label = "Unknown",
            badgeText = Color.parseColor("#8E8E93"),
            badgeFill = Color.parseColor("#1C8E8E93"),
            accent = Color.parseColor("#8E8E93"),
            description = "Connection security not determined yet",
        )
    }

    /**
     * Applies shared glyph size, padding, colors, and capsule background to
     * both the address-bar badge and the page-menu security row. The glyph is
     * sized in dp because the 14dp capsule is fixed-size artwork rather than
     * body text.
     */
    private fun applySecurityCapsuleStyle(
        badge: TextView,
        state: TabSecurityState,
        style: SecurityStyle,
    ) {
        val isFair = state == TabSecurityState.Fair
        badge.text = style.symbol ?: "?"
        badge.setTextSize(TypedValue.COMPLEX_UNIT_DIP, if (isFair) 12f else 9f)
        badge.setPadding(dp(4), if (isFair) dp(3) else 0, dp(4), 0)
        badge.setTextColor(style.badgeText)
        badge.background = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = 999f
            setColor(style.badgeFill)
        }
    }

    /**
     * Draws the resting address bar's security capsule. Editing and the start
     * page hide it; a verdict without a symbol (unknown, unavailable) leaves
     * the bar clean, like the macOS identity badge without a symbol.
     */
    private fun updateSecurityBadge() {
        val badge = binding.tvSecurityBadge
        val state = if (isEditingAddress) null else displayedSecurityState()
        val style = state?.let(::securityStyle)
        if (state == null || style == null || style.symbol == null) {
            badge.visibility = View.GONE
            return
        }
        applySecurityCapsuleStyle(badge, state, style)
        badge.contentDescription = style.description
        badge.visibility = View.VISIBLE
    }

    /**
     * Keeps the badge's Verifier verdict in step with the tab on screen
     * (macOS RealmAssuranceMonitor): polls that tab's Front, Service and active
     * dependencies, and drops the verdict as soon as the address is no longer
     * an ACTR application or another tab owns the content area.
     */
    private fun syncAssurance() {
        val tab = displayedTab()?.takeIf(::canPollAssurance)
        if (tab?.tabId == assuranceTabId && tab?.frontRevision == assuranceFrontRevision) return
        assurancePoll?.cancel()
        assurancePoll = null
        assuranceExpiry?.cancel()
        assuranceExpiry = null
        assuranceTabId = tab?.tabId
        assuranceFrontRevision = tab?.frontRevision
        val revision = tab?.frontRevision
        if (tab != null && revision != null) {
            assurancePoll = lifecycleScope.launch {
                while (isActive) {
                    val assurance = queryAssurance(tab, revision)
                    if (assuranceTabId != tab.tabId || assuranceFrontRevision != revision) {
                        return@launch
                    }
                    if (assurance == null) {
                        assuranceVerdicts.remove(tab.tabId)
                        assuranceExpiry?.cancel()
                        assuranceExpiry = null
                    } else {
                        assuranceVerdicts[tab.tabId] = AssuranceVerdict(revision, assurance)
                        scheduleAssuranceExpiry(tab.tabId, revision)
                    }
                    updateSecurityBadge()
                    delay(ASSURANCE_POLL_MS)
                }
            }
        }
        updateSecurityBadge()
    }

    /**
     * Re-evaluates the cached round at the earliest endpoint expiry, without
     * querying. The 10s Verifier poll normally refreshes first; this only
     * downgrades the badge when a refresh stalls or fails.
     */
    private fun scheduleAssuranceExpiry(tabId: String, frontRevision: String) {
        assuranceExpiry?.cancel()
        assuranceExpiry = lifecycleScope.launch {
            while (isActive) {
                val assurance = assuranceVerdicts[tabId]
                    ?.takeIf { it.frontRevision == frontRevision }
                    ?.assurance ?: return@launch
                val now = System.currentTimeMillis()
                val next = assurance.nextExpiry(now) ?: return@launch
                delay((next - now).coerceAtLeast(1L))
                if (assuranceTabId != tabId || assuranceFrontRevision != frontRevision) {
                    return@launch
                }
                updateSecurityBadge()
            }
        }
    }

    /**
     * Drops the cached verdict and rebuilds the Discovery graph after the Front
     * selects a new topology (macOS `RealmAssuranceMonitor.topologyChanged`,
     * Windows `ActrBadgeMonitor` on `TopologyChanged`).
     */
    private fun onTopologyChanged(tabId: String, frontRevision: String) {
        assuranceVerdicts[tabId]
            ?.takeIf { it.frontRevision == frontRevision }
            ?.let { assuranceVerdicts.remove(tabId) }
        realmDiscovery.topologyChanged(tabId, frontRevision)
        val displayed = displayedTab()
        if (displayed?.tabId == tabId && displayed.frontRevision == frontRevision) {
            if (assuranceTabId == tabId && assuranceFrontRevision == frontRevision) {
                restartAssurancePoll()
            } else {
                syncAssurance()
            }
        } else {
            updateSecurityBadge()
        }
    }

    /**
     * A Service reconnect invalidates one badge round (Windows
     * `ActrBadgeMonitor.OnReconnect`) and tells an open Discovery page to drop
     * its stale connection (`sourceChanged`).
     */
    private fun onServiceReconnect(tabId: String) {
        runOnUiThread {
            if (isFinishing || isDestroyed) return@runOnUiThread
            assuranceVerdicts.remove(tabId)
            realmDiscovery.sourceChanged(tabId)
            if (assuranceTabId == tabId) restartAssurancePoll() else updateSecurityBadge()
        }
    }

    private fun restartAssurancePoll() {
        assurancePoll?.cancel()
        assurancePoll = null
        assuranceExpiry?.cancel()
        assuranceExpiry = null
        assuranceTabId = null
        assuranceFrontRevision = null
        syncAssurance()
    }

    /** A loaded ACTR application whose App Profile carries a Verifier. */
    private fun canPollAssurance(tab: GuestTabStore.GuestTab): Boolean {
        if (!tab.isLoaded || !TabSecurityPolicy.canOpenDiscovery(tab.address)) return false
        val profileJson = tab.profileJson ?: return false
        return runCatching { JSONObject(profileJson).optJSONObject("verifier") }.getOrNull() != null
    }

    /**
     * One Verifier round over the application's Front, Service and the
     * dependencies of the Front's active topology (macOS `badgeAssurance`).
     * The Service runtime is shared with the Guest and Discovery, so an
     * already open one is reused.
     */
    private suspend fun queryAssurance(
        tab: GuestTabStore.GuestTab,
        frontRevision: String,
    ): RealmAssurance? {
        return try {
            val source = discoverySource(tab) ?: return null
            val members = source.badgePackages() ?: return null
            val dependencies = members.filter { it.reference != source.primaryPackage }
            val front = members.first { it.reference == source.frontPackage }
            val endpoint = withContext(Dispatchers.IO) {
                realmServiceInvoker.discoveryEndpoint(
                    tabId = tab.tabId,
                    frontRevision = frontRevision,
                    profileJson = source.profileJson,
                    packageBytes = source.packageBytes,
                )
            }
            val instances = RealmDiscoverySession.discoverInstances(
                packages = dependencies,
                realm = source.realm,
                discover = { actrType -> candidatesOf(endpoint, actrType) },
            )
            val dependencyIds = instances
                .flatMap { it.actrIds }
                .filter { it != endpoint.frontId && it != endpoint.serviceId }
                .toSet()
            // An ambiguous type, a capped lookup, a failed lookup or an
            // instance without its own row cannot produce a trusted badge.
            val complete = dependencies.all { dependency ->
                source.packages.count { it.actrType == dependency.actrType } == 1
            } && instances.all { instance ->
                !instance.limitReached && instance.errorMessage == null &&
                    (instance.actrType == front.actrType || instance.actrIds.any { it in dependencyIds })
            }
            val response = withContext(Dispatchers.IO) {
                endpoint.applicationAssurance(endpoint.frontId, endpoint.serviceId, dependencyIds.sorted())
            }
            // A hard rebind or a replaced runtime must not publish a verdict
            // for the previous Front/Service connection.
            realmServiceInvoker.confirmDiscoveryEndpoint(tab.tabId, frontRevision, endpoint)
            val json = response.valueJson ?: return null
            RealmAssurance.parse(
                json = json,
                front = endpoint.frontId,
                service = endpoint.serviceId.takeIf { members.any { it.reference == source.primaryPackage } },
                dependencies = dependencyIds,
                complete = complete,
            )
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            AppLog.w(TAG, e) { "ACTR badge assurance query failed for ${tab.tabId}" }
            null
        }
    }

    private fun onAddressFocusChanged(focused: Boolean) {
        if (focused == isEditingAddress) return
        isEditingAddress = focused
        if (!GuestPresentation.useEmbeddedSurface) {
            // The Guest lives in a window of its own. While the address bar
            // is edited, that window must not hold window focus, or the
            // keyboard would stay with the Guest instead of the address bar.
            guestSurfaceController.setGuestFocusable(!focused)
        }
        if (focused) {
            // The resting bar names the page on screen; editing needs the
            // address itself. Rendered here, not from the resting text, so the
            // field never shows a name the user cannot edit.
            val address = viewModel.state.value.addressBarText
            if (binding.etAddress.text.toString() != address) {
                binding.etAddress.setText(address)
                binding.etAddress.setSelection(address.length)
            }
            if (!GuestPresentation.useEmbeddedSurface) {
                // The IME shows itself for a window that gains focus with a
                // focused field, but only when that window does not ask it to
                // stay hidden, and it treats a window that was not its client
                // as asking exactly that. Mark the window as wanting the
                // keyboard until it has regained the focus; the IME reads this
                // when the focus arrives and the window then goes back to
                // normal.
                window.setSoftInputMode(
                    WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE or
                        WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE,
                )
                restoreSoftInputModeWhenFocused = true
                if (binding.root.hasWindowFocus()) restoreAddressSoftInputMode()
            }
        } else {
            if (!GuestPresentation.useEmbeddedSurface) restoreAddressSoftInputMode()
            renderAddressBarText()
        }
        updateAddressBarMode()
    }

    /** Returns the window's keyboard behaviour to normal once the IME has
     *  had the chance to show the keyboard for the address bar. */
    private fun restoreAddressSoftInputMode() {
        if (!restoreSoftInputModeWhenFocused) return
        restoreSoftInputModeWhenFocused = false
        // Keep adjustResize: setSoftInputMode() replaces the whole field, and
        // dropping the adjust bits would stop the window shrinking for the
        // keyboard.
        window.setSoftInputMode(
            WindowManager.LayoutParams.SOFT_INPUT_STATE_UNCHANGED or
                WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE,
        )
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        // Window focus comes back here from the Guest's window when the
        // address bar starts being edited (see onAddressFocusChanged).
        if (hasFocus && restoreSoftInputModeWhenFocused) {
            binding.root.post { restoreAddressSoftInputMode() }
        }
    }

    /** Paints the bar for its current mode: the address while the field is
     *  focused (the user's edit must survive every state update), the page
     *  name while it rests. */
    private fun renderAddressBarText(address: String = viewModel.state.value.addressBarText) {
        if (isEditingAddress) return
        val tab = displayedTab()
        val text = AddressBarText.resting(
            address = address,
            displayedAddress = tab?.address,
            displayedTitle = tab?.title,
        )
        if (binding.etAddress.text.toString() == text) return
        binding.etAddress.setText(text)
        binding.etAddress.setSelection(text.length)
    }

    /**
     * Three address-bar layouts, mirroring iOS:
     * - start page (no address, not editing): a plain magnifier with no
     *   action on the left, no reload on the right;
     * - resting page: the page menu on the left, reload on the right;
     * - editing: the navigation pair and the menu hide, a clear button sits
     *   beside the field, and the view switcher becomes a close-editor X.
     */
    private fun updateAddressBarMode() {
        val editing = isEditingAddress
        val startPage = isStartPageVisible()

        if (editing) {
            binding.ivAddressLeading.visibility = View.GONE
            binding.ivAddressTrailing.visibility = View.GONE
            // The clear button belongs to the focused field only; the dark
            // circle matches the address text, the glyph the white capsule.
            binding.ivClear.visibility =
                if (binding.etAddress.hasFocus() && binding.etAddress.text.isNotEmpty()) {
                    View.VISIBLE
                } else {
                    View.GONE
                }
            binding.ivClear.setColorFilter(Color.WHITE)
            binding.ivBack.visibility = View.GONE
            binding.llNavButtons.visibility = View.GONE
            binding.ivTabs.setImageResource(R.drawable.ic_close)
            binding.ivTabs.setColorFilter(Color.parseColor("#1D1D1F"))
            updateSecurityBadge()
            return
        }

        binding.ivClear.visibility = View.GONE
        binding.ivAddressLeading.visibility = View.VISIBLE
        binding.ivAddressLeading.setImageResource(
            if (startPage) R.drawable.ic_tab_search else R.drawable.ic_home_menu,
        )
        // The glyph is a search hint on the start page and the page menu on a
        // page, so its accessibility label follows the same two states.
        binding.ivAddressLeading.contentDescription =
            getString(if (startPage) R.string.home_address_search else R.string.home_page_menu)
        binding.ivAddressLeading.setColorFilter(Color.parseColor("#8E8E93"))
        updateSecurityBadge()
        binding.ivAddressTrailing.visibility = if (startPage) View.GONE else View.VISIBLE
        binding.ivAddressTrailing.setImageResource(R.drawable.ic_home_refresh)
        binding.ivAddressTrailing.setColorFilter(Color.parseColor("#8E8E93"))

        if (navAreaExpanded) {
            binding.ivBack.visibility = View.GONE
            binding.llNavButtons.visibility = View.VISIBLE
            updateNavButtons()
        } else {
            binding.ivBack.visibility = View.VISIBLE
            binding.llNavButtons.visibility = View.GONE
        }
        binding.ivTabs.setImageResource(R.drawable.ic_home_tabs)
        binding.ivTabs.setColorFilter(Color.parseColor("#1D1D1F"))
    }

    private fun onTabsButtonClick() {
        if (isEditingAddress) {
            exitAddressEditing()
            return
        }
        awaitingOverviewResult = true
        overviewSelectionVersion = GuestTabStore.selectionVersion
        captureSnapshotThen {
            startActivity(android.content.Intent(this, TabOverviewActivity::class.java))
        }
    }

    /** Leaves address editing. [hideKeyboard] is off when the keyboard is
     *  about to be used elsewhere, such as by a Guest field the user just
     *  tapped: hiding it there would close the keyboard between the two
     *  fields and the user would have to tap again to keep typing. */
    private fun exitAddressEditing(hideKeyboard: Boolean = true) {
        cancelAddressKeyboardDismissalCheck()
        binding.etAddress.clearFocus()
        if (!hideKeyboard) return
        val imm = getSystemService(INPUT_METHOD_SERVICE) as? android.view.inputmethod.InputMethodManager
        imm?.hideSoftInputFromWindow(binding.etAddress.windowToken, 0)
    }

    private fun onAddressLeadingClick() {
        if (isEditingAddress) return
        if (isStartPageVisible()) return // plain search glyph, no action
        showPageMenu()
    }

    private fun onAddressTrailingClick() {
        if (isEditingAddress) return
        if (isStartPageVisible()) return
        refreshCurrentPage()
    }

    private fun refreshCurrentPage() {
        when (val refresh = GuestRefreshPolicy.resolve(currentWebTabId, GuestTabStore.activeTab())) {
            GuestRefresh.Web -> webView.reload()
            is GuestRefresh.LoadedGuest -> refreshLoadedGuest(refresh.tab)
            is GuestRefresh.Navigate -> submitNavigation(refresh.address)
            GuestRefresh.Ignored -> Unit
        }
    }

    /**
     * Rebuilds a loaded guest from its verified package as a new Front
     * revision (macOS reloadCurrentTab's reload nonce). The Realm is not
     * resolved again, so a retired Realm cannot fail a live tab.
     */
    private fun refreshLoadedGuest(tab: GuestTabStore.GuestTab) {
        val previousRegistration = frontRevisionRegistry.registration(tab.tabId)
        val frontRevision = UUID.randomUUID().toString()
        val attachmentId = UUID.randomUUID().toString()
        latestGuestAttachRevision = frontRevision
        showGuestSurface(
            tabId = tab.tabId,
            fingerprint = tab.fingerprint!!,
            packageBytes = tab.packageBytes!!,
            profileJson = profileWithScrollOffsets(tab),
            frontRevision = frontRevision,
            attachmentId = attachmentId,
            reuseLoaded = false,
            shouldEmbed = { latestGuestAttachRevision == frontRevision },
            beforeCommit = {
                // The previous Front keeps serving the tab while the rebuild
                // is staged; ownership moves in one step at commit.
                closeGuestSessions(setOf(tab.tabId))
                frontRevisionRegistry.activate(tab.tabId, frontRevision, attachmentId)
            },
        ) { result, errorMessage, embedded ->
            val isCurrent = latestGuestAttachRevision == frontRevision
            if (result == RendererAttachResult.ATTACHED) {
                if (isCurrent) latestGuestAttachRevision = null
                GuestTabStore.upsert(
                    GuestTabStore.GuestTab(
                        tabId = tab.tabId,
                        title = tab.title,
                        address = tab.address,
                        realmName = tab.realmName,
                        fingerprint = tab.fingerprint,
                        packageBytes = tab.packageBytes,
                        profileJson = tab.profileJson,
                        frontRevision = frontRevision,
                        scrollOffsets = tab.scrollOffsets,
                    ),
                    activate = embedded,
                )
                updateNavButtons()
                return@showGuestSurface
            }
            if (!isCurrent) {
                // A newer attach owns the surface; only drop this attempt's
                // registration if it is still the active one.
                frontRevisionRegistry.closeAttachmentIfCurrent(tab.tabId, frontRevision, attachmentId)
                return@showGuestSurface
            }
            latestGuestAttachRevision = null
            closeGuestSessionIfCurrent(tab.tabId, frontRevision, attachmentId)
            restorePreviousRegistration(previousRegistration)
            presentError(
                "Could Not Refresh Guest",
                DiagnosticLog.failure(this, tab.address, errorMessage ?: "The Guest could not be refreshed."),
            )
        }
    }

    private fun pageAddress(): String? =
        GuestTabStore.activeTab()?.address?.takeIf { it.isNotEmpty() }
            // The bar names the page at rest, so the menu's address comes
            // from the navigation state rather than the field's text.
            ?: viewModel.state.value.addressBarText.takeIf { it.isNotEmpty() }

    /** The page menu, opening downward from the capsule: bookmark/unbookmark,
     *  open in a new tab, copy the URL. It never covers the address field. */
    private fun showPageMenu() {
        dismissPageMenu()
        val address = pageAddress() ?: return
        // Favorites never persist invite arguments, so the toggle resolves the
        // same stripped address the bookmark sheet saves.
        val favoriteAddress = PageMenuPolicy.favoriteAddress(address, ActrLinkInvite::strippingInviteArgs)
        val anchor = binding.etAddress.parent as? View ?: return
        val menu = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            // The card fills the width of its window; taps between its rows
            // belong to the card, not to the overlay that closes the menu.
            isClickable = true
            background = GradientDrawable().apply {
                shape = GradientDrawable.RECTANGLE
                cornerRadius = dp(16).toFloat()
                setColor(Color.WHITE)
                setStroke(dp(1), Color.parseColor("#E5E5EA"))
            }
        }
        val favorited = FavoriteStore.contains(favoriteAddress)
        var dismissMenu: () -> Unit = {}

        displayedSecurityState()?.let { state ->
            val source = displayedTab()?.takeIf(::canOpenDiscovery)
            val jump = source?.let { tab ->
                {
                    dismissMenu()
                    openDiscovery(tab)
                }
            }
            menu.addView(securityMenuRow(state, jump))
            menu.addView(menuDivider())
        }

        // System pages (`about:`) and other non-addressable targets cannot be
        // added to Favorites, so they never offer an action that would do nothing.
        if (FavoriteStore.canBookmark(favoriteAddress)) {
            menu.addView(menuRow(if (favorited) "Remove from Favorites" else "Add to Favorites") {
                dismissMenu()
                if (favorited) {
                    FavoriteStore.remove(favoriteAddress)
                } else {
                    BookmarkSheet(
                        this,
                        initialTitle = favoriteTitle(favoriteAddress),
                        initialAddress = favoriteAddress,
                        onSave = { title, editedAddress ->
                            val target = PageMenuPolicy.favoriteAddress(
                                editedAddress,
                                ActrLinkInvite::strippingInviteArgs,
                            )
                            FavoriteStore.add(title = title.ifEmpty { target }, address = target)
                        },
                    ).show()
                }
            })
        }
        menu.addView(menuRow("Open in New Tab") {
            dismissMenu()
            PageMenuPolicy.openInNewTab(
                address,
                clearActiveTab = { GuestTabStore.setActive(null) },
                navigate = ::submitNavigation,
            )
        })
        menu.addView(menuRow("Copy URL") {
            dismissMenu()
            val clipboard = getSystemService(CLIPBOARD_SERVICE) as ClipboardManager
            clipboard.setPrimaryClip(ClipData.newPlainText("url", address))
        })

        val width = anchor.width
        menu.measure(
            View.MeasureSpec.makeMeasureSpec(width, View.MeasureSpec.EXACTLY),
            View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED),
        )
        if (GuestPresentation.useEmbeddedSurface) {
            val window = PopupWindow(menu, width, ViewGroup.LayoutParams.WRAP_CONTENT, true)
            window.isOutsideTouchable = true
            window.setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            window.elevation = dp(8).toFloat()
            dismissMenu = { window.dismiss() }
            window.showAsDropDown(anchor, 0, dp(8))
        } else {
            dismissMenu = showPageMenuWindow(menu, anchor, width)
        }
    }

    /**
     * Presents the page menu in a window of its own on the renderer-window
     * path. Below API 33 the Guest lives in a renderer-owned Activity window
     * stacked above this Activity. A PopupWindow is a sub-window of this
     * Activity and is therefore drawn below that Guest window, so the menu
     * would be hidden under the Guest. A Dialog is another Activity window
     * created after the Guest's, so it stacks on top.
     * Its transparent full-screen content closes the menu on an outside tap,
     * and the card keeps the popup's width and 8dp gap below the capsule.
     */
    private fun showPageMenuWindow(menu: LinearLayout, anchor: View, width: Int): () -> Unit {
        val menuHeight = menu.measuredHeight
        val gap = dp(8)
        menu.elevation = dp(8).toFloat()
        val overlay = FrameLayout(this).apply {
            isClickable = true
            setOnClickListener { dismissPageMenu() }
        }
        // The dialog's window starts below the status bar, so the menu is
        // placed from the overlay's own screen origin once it is laid out;
        // display coordinates alone would shift the card down by that inset.
        menu.visibility = View.INVISIBLE
        overlay.addView(menu, FrameLayout.LayoutParams(width, menuHeight))
        overlay.addOnLayoutChangeListener(object : View.OnLayoutChangeListener {
            override fun onLayoutChange(
                view: View,
                left: Int,
                top: Int,
                right: Int,
                bottom: Int,
                oldLeft: Int,
                oldTop: Int,
                oldRight: Int,
                oldBottom: Int,
            ) {
                if (overlay.width <= 0 || overlay.height <= 0) return
                overlay.removeOnLayoutChangeListener(this)
                overlay.post {
                    val anchorLocation = IntArray(2)
                    val overlayLocation = IntArray(2)
                    anchor.getLocationOnScreen(anchorLocation)
                    overlay.getLocationOnScreen(overlayLocation)
                    val leftMargin = (anchorLocation[0] - overlayLocation[0])
                        .coerceIn(0, (overlay.width - width).coerceAtLeast(0))
                    val topMargin = (anchorLocation[1] - overlayLocation[1] + anchor.height + gap)
                        .coerceIn(0, (overlay.height - menuHeight).coerceAtLeast(0))
                    menu.layoutParams = FrameLayout.LayoutParams(width, menuHeight).apply {
                        this.leftMargin = leftMargin
                        this.topMargin = topMargin
                    }
                    menu.visibility = View.VISIBLE
                }
            }
        })
        val dialog = Dialog(this)
        dialog.requestWindowFeature(Window.FEATURE_NO_TITLE)
        dialog.setContentView(overlay)
        dialog.setCancelable(true)
        dialog.setCanceledOnTouchOutside(false)
        dialog.window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND)
            // A transparent window across the app area: taps outside the
            // card land on the overlay and close the menu. The card is
            // placed from the overlay's own laid-out screen origin.
            addFlags(
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                    WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
            )
            setGravity(Gravity.TOP or Gravity.START)
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
            WindowCompat.setDecorFitsSystemWindows(this, false)
            @Suppress("DEPRECATION")
            setWindowAnimations(0)
        }
        dialog.setOnDismissListener {
            if (pageMenuDialog === dialog) pageMenuDialog = null
        }
        pageMenuDialog = dialog
        dialog.show()
        return { dialog.dismiss() }
    }

    private fun dismissPageMenu() {
        pageMenuDialog?.dismiss()
        pageMenuDialog = null
    }

    /**
     * The page menu's first row: the badge verdict in full, and — for the ACTR
     * application on screen — the jump into its Discovery graph, the same page
     * macOS opens from the tab's identity badge.
     */
    private fun securityMenuRow(state: TabSecurityState, jump: (() -> Unit)?): LinearLayout {
        val style = securityStyle(state)
        return LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), 0, dp(16), 0)
            minimumHeight = dp(44)
            if (jump != null) setOnClickListener { jump() }

            addView(TextView(context).apply {
                gravity = Gravity.CENTER
                includeFontPadding = false
                setTypeface(typeface, android.graphics.Typeface.BOLD)
                minWidth = dp(18)
                applySecurityCapsuleStyle(this, state, style)
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, dp(14)))

            addView(TextView(context).apply {
                text = style.label
                gravity = Gravity.CENTER_VERTICAL
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
                setTypeface(typeface, android.graphics.Typeface.BOLD)
                setTextColor(style.accent)
            }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginStart = dp(8)
            })

            if (jump != null) {
                addView(TextView(context).apply {
                    text = "›"
                    gravity = Gravity.CENTER_VERTICAL
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f)
                    setTextColor(Color.parseColor("#8E8E93"))
                })
            }
        }
    }

    /** macOS `canOpenDiscovery`: the loaded ACTR application on screen. */
    private fun canOpenDiscovery(tab: GuestTabStore.GuestTab): Boolean =
        tab.isLoaded &&
            tab.tabId == displayedContentTabId &&
            guestSurfaceController.showingTabId == tab.tabId &&
            TabSecurityPolicy.canOpenDiscovery(tab.address)

    /** Opens the Discovery graph for [source], keeping its tab open. */
    private fun openDiscovery(source: GuestTabStore.GuestTab) {
        submitNavigation(TabSecurityPolicy.discoveryAddress(source.tabId))
    }

    private fun menuRow(title: String, action: () -> Unit): TextView = TextView(this).apply {
        text = title
        gravity = Gravity.CENTER_VERTICAL
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
        setTextColor(Color.parseColor("#1D1D1F"))
        setPadding(dp(16), 0, dp(16), 0)
        minimumHeight = dp(44)
        setOnClickListener { action() }
    }

    private fun menuDivider(): View = View(this).apply {
        layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(1))
        setBackgroundColor(Color.parseColor("#EFEFF4"))
    }

    private fun dp(value: Int): Int =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, value.toFloat(), resources.displayMetrics).toInt()

    private fun onBackRequested() = navigateBack()

    private fun showNavigationButtons() {
        navAreaExpanded = true
        binding.ivBack.visibility = View.GONE
        binding.llNavButtons.visibility = View.VISIBLE
        updateNavButtons()
    }

    /** Only an accepted navigation — one that advances the generation —
     *  supersedes an in-flight restore. Rejected input (unsupported address,
     *  blank invite) leaves the restore running. */
    private fun submitNavigation(rawInput: String) {
        val before = viewModel.currentGeneration()
        viewModel.submit(rawInput)
        if (viewModel.currentGeneration() != before) pendingRestore = null
    }

    private fun navigateBack() {
        // Editing the address bar is the innermost state: Back leaves it and
        // does nothing else. The keyboard normally consumes that press, but
        // it is not up when the field is focused without it.
        if (isEditingAddress) {
            exitAddressEditing()
            return
        }
        // A restore in flight owns the next completion; ignore extra taps.
        if (pendingRestore != null) return
        // The WebView owns in-page history within the current web stretch.
        if (currentWebTabId != null && webView.canGoBack()) {
            webHistoryTraversal = true
            webView.goBack()
            updateNavButtons()
            return
        }
        val tabId = displayedContentTabId
        val target = tabId?.let { histories[it]?.backStack?.lastOrNull() }
        if (tabId != null && target != null) {
            restoreHistoryEntry(tabId, target, isBack = true)
            return
        }
        // The system back gesture still exits when no history remains; the
        // on-screen back button is disabled in that state instead.
        finish()
    }

    private fun navigateForward() {
        if (pendingRestore != null) return
        if (currentWebTabId != null && webView.canGoForward()) {
            webHistoryTraversal = true
            webView.goForward()
            updateNavButtons()
            return
        }
        val tabId = displayedContentTabId ?: return
        val target = histories[tabId]?.forwardStack?.lastOrNull() ?: return
        restoreHistoryEntry(tabId, target, isBack = false)
    }

    /** Re-shows a history entry inside its own tab. A still-loaded guest
     *  reattaches immediately and commits the stack mutation synchronously;
     *  anything else navigates with a [PendingRestore] token and commits only
     *  when that exact navigation completes. */
    private fun restoreHistoryEntry(tabId: String, address: String, isBack: Boolean) {
        val tab = GuestTabStore.tabs().firstOrNull { it.tabId == tabId } ?: return
        val isWeb = AddressEntry.parse(address) is AddressEntry.Web
        if (tab.isLoaded && !isWeb && tab.address == address) {
            commitRestore(tabId, address, isBack)
            reattachLoadedGuest(tab)
            viewModel.displayAddress(address)
            updateNavButtons()
            return
        }
        submitNavigation(address)
        // submit() synchronously bumps the generation, so this token names
        // exactly the navigation it started.
        pendingRestore = PendingRestore(tabId, isBack, viewModel.currentGeneration())
    }

    /** Applies a restore's stack mutation exactly once, on completion. */
    private fun commitRestore(tabId: String, address: String, isBack: Boolean) {
        val history = historyFor(tabId)
        if (isBack) {
            history.backStack.removeLastOrNull()
            history.currentAddress?.let(history.forwardStack::add)
        } else {
            history.forwardStack.removeLastOrNull()
            history.currentAddress?.let(history.backStack::add)
        }
        history.currentAddress = address
    }

    /** Records an address-bar/favorite navigation in the tab's own history.
     *  Explicit tab operations (overview selections, session restore) use
     *  [syncCurrentEntry] instead, which never touches the stacks. */
    private fun recordNavigation(tabId: String, address: String, generation: Int) {
        val history = historyFor(tabId)
        val pending = pendingRestore
        when {
            tabReloadGeneration == generation -> {
                // A tab selection reloaded existing content; keep both stacks.
                tabReloadGeneration = null
                history.currentAddress = address
            }
            pending != null && pending.generation == generation -> {
                pendingRestore = null
                commitRestore(pending.tabId, address, pending.isBack)
            }
            else -> {
                // A newer navigation supersedes any restore that never completed.
                // Its stacks were never mutated, so there is nothing to roll back.
                // An OLDER completion (a background adoption finishing late) must
                // not consume or clear a restore that a newer navigation owns.
                if (pending != null && pending.generation < generation) {
                    pendingRestore = null
                }
                val current = history.currentAddress
                // Web-to-web navigation inside one stretch is already covered by
                // the WebView's own history; pushing it here too would make back
                // revisit the same address twice.
                val coveredByWebView = current != null && currentWebTabId == tabId &&
                    AddressEntry.parse(current) is AddressEntry.Web
                if (current != null && current != address && !coveredByWebView) {
                    history.backStack += current
                }
                history.forwardStack.clear()
                history.currentAddress = address
            }
        }
        updateNavButtons()
    }

    /** Tracks which address is on screen after a non-history tab switch.
     *  Selection is not a navigation: both stacks, including forward
     *  entries, stay intact. */
    private fun syncCurrentEntry(tabId: String, address: String) {
        historyFor(tabId).currentAddress = address
        updateNavButtons()
    }

    private fun updateNavButtons() {
        val tabId = displayedContentTabId
        val history = tabId?.let { histories[it] }
        val web = currentWebTabId != null
        val backEnabled = (web && webView.canGoBack()) || history?.backStack?.isNotEmpty() == true
        val forwardEnabled = (web && webView.canGoForward()) || history?.forwardStack?.isNotEmpty() == true
        val anyNavEnabled = backEnabled || forwardEnabled
        val enabledColor = Color.parseColor("#1D1D1F")
        val disabledColor = Color.parseColor("#C7C7CC")

        binding.ivBack.isEnabled = anyNavEnabled
        binding.ivBack.setColorFilter(if (anyNavEnabled) enabledColor else disabledColor)
        binding.ivBack.alpha = 1f

        binding.ivNavBack.isEnabled = backEnabled
        binding.ivNavForward.isEnabled = forwardEnabled
        binding.ivNavBack.setColorFilter(if (backEnabled) enabledColor else disabledColor)
        binding.ivNavForward.setColorFilter(if (forwardEnabled) enabledColor else disabledColor)
        binding.ivNavBack.alpha = 1f
        binding.ivNavForward.alpha = 1f
        syncAssurance()
    }

    companion object {
        private const val TAG = "HomeActivity"
        private const val SNAPSHOT_MAX_WIDTH = 540
        private const val SNAPSHOT_TIMEOUT_MS = 1000L
        /** Delay before a finished page's card is captured a second time.
         *  Pages can swap their content after the load event without telling
         *  the host, so the settled frame replaces the first capture. */
        private const val WEB_CARD_SETTLE_MS = 500L
        /** How long the keyboard must stay down before leaving address editing. */
        private const val KEYBOARD_DISMISSAL_CONFIRM_MS = 300L
        private const val HISTORY_PAGE_SIZE = 200
        /** One silent reload per tab within this window; a second exit shows
         *  the crash dialog instead of reloading a crash loop forever. */
        private const val SILENT_RELOAD_WINDOW_MS = 30_000L

        /** Opacity of a nav glyph with no history in that direction. */
        private const val DISABLED_NAV_ALPHA = 0.35f

        /** How often the displayed application's Verifier verdict refreshes. */
        private const val ASSURANCE_POLL_MS = 10_000L

        /** Fresh tabs opened from the blank state get this prefix. A web
         *  address submitted inside an existing tab converts that tab in
         *  place instead, keeping its ID (macOS navigateCurrentTab). */
        private const val WEB_TAB_PREFIX = "web:"

        /** Schemes the content-area WebView navigates itself. Address-bar
         *  input never reaches the WebView with any other scheme; this list
         *  only guards in-page and redirect navigations. */
        private val WEB_VIEW_SCHEMES = setOf("http", "https", "about", "data", "blob")
    }
}

/** The address the bar shows after a failed or invalidated verified open.
 *  A still-open outgoing web tab keeps its own address; otherwise a
 *  restorable previous Guest keeps its address; a blank content area clears
 *  the bar. Web tabs never activate a [FrontRevisionRegistry] entry, so the
 *  registration check alone cannot recognize them. */
internal fun failedOpenRollbackAddress(
    webTabStillOpen: Boolean,
    webAddress: String,
    restoredGuestAddress: String,
): String = if (webTabStillOpen) webAddress else restoredGuestAddress
