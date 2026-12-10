package io.actrium.app.home

import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.text.InputType
import android.util.TypedValue
import android.view.ViewGroup
import android.view.SurfaceView
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.viewModels
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import io.actrium.app.core.actr.ActrLinkInvite
import io.actrium.app.core.actr.ActrPackageVerifier
import io.actrium.app.BuildConfig
import io.actrium.app.core.actr.RealmFrontResolver
import io.actrium.app.core.actr.RealmJoinService
import io.actrium.app.core.log.AppLog
import io.actrium.app.databinding.ActivityHomeBinding
import io.actrium.app.renderer.RendererAttachResult
import io.actrium.app.renderer.RendererProcessPool
import io.actrium.app.renderer.RendererTabAttachment
import io.actrium.app.renderer.KeelCapabilityRequest
import io.actrium.app.renderer.KeelCapabilityResult
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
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
 * The content area stays reserved for the guest (KeelHost step): verification
 * details go to the logs, failures go to a modal alert (macOS
 * presentRealmLinkError), never into the content area.
 */
class HomeActivity : AppCompatActivity() {

    private lateinit var binding: ActivityHomeBinding
    private val guestFileImporter = GuestFileImportController(this)
    private val guestSpeech = GuestSpeechController(this) { tabId, eventName, payload ->
        rendererPool.emitGuestEvent(tabId, eventName, payload)
    }
    private val guestTts = GuestTtsController(this)
    private val guestStorage: GuestLocalStorage by lazy { GuestLocalStorage(applicationContext) }
    private val permissionController: GuestPermissionController by lazy {
        GuestPermissionController(this, frontRevisionRegistry::isCurrent)
    }
    private val frontRevisionRegistry = FrontRevisionRegistry()
    private val realmServiceInvoker: RealmServiceInvoker by lazy {
        RealmServiceInvoker(applicationContext, frontRevisionRegistry) { tabId, eventName, payload ->
            rendererPool.emitGuestEvent(tabId, eventName, payload)
        }
    }
    private val capabilityBroker: KeelCapabilityBroker by lazy {
        KeelCapabilityBroker(
            authorizer = permissionController,
            onTabTitle = viewModel::setGuestTitle,
            fileExporter = KeelCapabilityBroker.FileExporter(::saveGuestFile),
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
            isFrontRevisionCurrent = frontRevisionRegistry::isCurrent,
        )
    }
    private val rendererPool: RendererProcessPool by lazy {
        RendererProcessPool(
            context = applicationContext,
            onRendererCrashed = { fingerprint, attachments ->
                attachments.forEach(::closeInvalidatedGuestSession)
                presentError(
                    "Renderer Crashed",
                    "The renderer process for $fingerprint exited unexpectedly " +
                        "(tabs: ${attachments.joinToString { it.tabId }}). Reload the address to retry.",
                )
            },
            capabilityHandler = capabilityBroker,
            onTabClosed = { tabId -> closeGuestSessions(setOf(tabId)) },
            onTabInvalidated = ::closeInvalidatedGuestSession,
        )
    }
    private lateinit var guestSurfaceController: GuestSurfaceController
    private val viewModel: HomeViewModel by viewModels {
        HomeViewModelFactory(
            realmResolver = RealmFrontResolver(applicationContext),
            joinService = RealmJoinService(applicationContext),
            verifier = ActrPackageVerifier(applicationContext),
        )
    }
    private var inviteDialog: AlertDialog? = null
    private var errorDialog: AlertDialog? = null
    private var latestGuestAttachRevision: String? = null
    private var awaitingOverviewResult = false
    private var overviewSelectionVersion = 0L
    private var pendingExport: PendingExport? = null
    private val exportDocumentLauncher = registerForActivityResult(
        ActivityResultContracts.CreateDocument("*/*"),
        ::onExportDestination,
    )

    private data class PendingExport(
        val bytes: ByteArray,
        val completion: (KeelCapabilityResult) -> Unit,
    )

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        GuestTabStore.init(applicationContext)
        FavoriteStore.init(applicationContext)
        binding = ActivityHomeBinding.inflate(layoutInflater)
        setContentView(binding.root)
        configureKeyboardAvoidance()

        // The content area hosts the renderer process's SurfacePackage.
        val surfaceView = SurfaceView(this)
        binding.flGuestContent.addView(
            surfaceView,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        guestSurfaceController = GuestSurfaceController(surfaceView, rendererPool)

        binding.ivBack.setOnClickListener { onBackRequested() }
        binding.ivTabs.setOnClickListener {
            awaitingOverviewResult = true
            overviewSelectionVersion = GuestTabStore.selectionVersion
            captureSnapshotThen {
                startActivity(android.content.Intent(this, TabOverviewActivity::class.java))
            }
        }
        binding.ivStar.setOnClickListener { toggleFavorite() }
        binding.etAddress.setOnEditorActionListener { _, actionId, _ ->
            if (actionId == EditorInfo.IME_ACTION_GO) {
                viewModel.submit(binding.etAddress.text.toString())
                true
            } else {
                false
            }
        }
        binding.etAddress.addTextChangedListener(object : android.text.TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit

            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit

            override fun afterTextChanged(s: android.text.Editable?) = updateStar()
        })

        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                launch {
                    viewModel.state.collect { state ->
                        if (binding.etAddress.text.toString() != state.addressBarText) {
                            binding.etAddress.setText(state.addressBarText)
                            binding.etAddress.setSelection(state.addressBarText.length)
                        }
                        state.guestTitles.forEach { (tabId, title) ->
                            GuestTabStore.updateTitle(tabId, title)
                        }
                        updateStar()
                    }
                }
                launch { viewModel.effects.collect(::performEffect) }
                launch { viewModel.verifiedFronts.collect(::loadVerifiedFront) }
            }
        }

        val restoredActive = GuestTabStore.activeTab()
        when {
            restoredActive == null -> guestSurfaceController.showBlank()
            restoredActive.isLoaded -> {
                // The verified package and renderer state survived the Activity.
                // Reattach them instead of restarting the Guest through a network
                // navigation; a disk-restored tab has no package and resolves below.
                val attachmentId = UUID.randomUUID().toString()
                frontRevisionRegistry.activate(
                    restoredActive.tabId,
                    restoredActive.frontRevision!!,
                    attachmentId,
                )
                guestSurfaceController.showGuest(
                    tabId = restoredActive.tabId,
                    fingerprint = restoredActive.fingerprint!!,
                    packageBytes = restoredActive.packageBytes!!,
                    profileJson = restoredActive.profileJson!!,
                    frontRevision = restoredActive.frontRevision!!,
                    attachmentId = attachmentId,
                    reuseLoaded = true,
                )
                viewModel.displayAddress(restoredActive.address)
            }
            else -> {
                // Persisted sessions only carry addresses. Resolve the active
                // address through verification; other tabs resolve lazily.
                viewModel.submit(restoredActive.address)
            }
        }
    }

    private fun loadVerifiedFront(front: VerifiedRealmFront) {
        if (!viewModel.isNavigationCurrent(front.navigationGeneration)) return
        val resolved = front.resolved
        val profileJson = JSONObject()
            .put("entry", resolved.verified.manifest.entry)
            .put("address", resolved.address)
            .put("realmName", resolved.realmName)
            .put("displayName", resolved.displayName)
            .put("issuerUrl", resolved.profile.issuerUrl)
            .put("providerId", resolved.profile.providerId)
            .put("frontType", resolved.profile.packageType)
            .put("serviceType", resolved.profile.serviceType)
            .put("verifiedProfileBody", resolved.verifiedProfileBody)
            .put(
                "trustedFrontKeyBase64",
                android.util.Base64.encodeToString(resolved.trustedKeyBytes, android.util.Base64.NO_WRAP),
            )
            .put("capabilities", resolved.capabilitiesJson)
            .put("permissions", org.json.JSONArray(resolved.verified.manifest.permissions))
            .toString()
        val previousActive = GuestTabStore.activeTab()
        val previousRegistration = previousActive?.let { frontRevisionRegistry.registration(it.tabId) }
        val frontRevision = UUID.randomUUID().toString()
        val attachmentId = UUID.randomUUID().toString()
        // Commit the tab only after its renderer attaches. A full process pool
        // must leave the previous active tab intact.
        val tab = GuestTabStore.GuestTab(
            tabId = resolved.realmName,
            title = resolved.displayName,
            address = resolved.address,
            fingerprint = resolved.publisherDomain,
            packageBytes = resolved.archiveBytes,
            profileJson = profileJson,
            frontRevision = frontRevision,
        )
        latestGuestAttachRevision = frontRevision
        guestSurfaceController.showGuest(
            tabId = tab.tabId,
            fingerprint = tab.fingerprint!!,
            packageBytes = tab.packageBytes!!,
            profileJson = tab.profileJson!!,
            frontRevision = frontRevision,
            attachmentId = attachmentId,
            shouldEmbed = {
                latestGuestAttachRevision == frontRevision &&
                    viewModel.isNavigationCurrent(front.navigationGeneration)
            },
            beforeCommit = {
                // The old root and its Service operations remain active while
                // the replacement is staged. Switch ownership only at commit.
                closeGuestSessions(setOf(resolved.realmName))
                frontRevisionRegistry.activate(resolved.realmName, frontRevision, attachmentId)
            },
        ) { result, errorMessage, embedded ->
            if (result == RendererAttachResult.ATTACHED) {
                // A confirmed background adoption updates the tab's contents,
                // but only an actual embed may replace the user's selection.
                if (latestGuestAttachRevision == frontRevision) latestGuestAttachRevision = null
                GuestTabStore.upsert(tab, activate = embedded)
                return@showGuest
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
                if (!isCurrent) return@showGuest
                // Only the failed tab's sessions are unreliable. A different
                // displayed tab remains healthy when this attempt never embedded.
                closeGuestSessions(setOf(tab.tabId))
                viewModel.displayAddress(
                    if (retainedPreviousTab) currentTabAddress(previousActive?.tabId) else "",
                )
                presentError(
                    "Could Not Open Guest",
                    errorMessage ?: "The Guest renderer was invalidated",
                )
                return@showGuest
            }
            if (result == RendererAttachResult.SUPERSEDED || latestGuestAttachRevision != frontRevision ||
                !viewModel.isNavigationCurrent(front.navigationGeneration)
            ) {
                if (latestGuestAttachRevision == frontRevision) latestGuestAttachRevision = null
                closeGuestSessionIfCurrent(tab.tabId, frontRevision, attachmentId)
                restorePreviousRegistration(previousRegistration)
                return@showGuest
            }
            latestGuestAttachRevision = null
            closeGuestSessionIfCurrent(tab.tabId, frontRevision, attachmentId)
            val previousRestored = restorePreviousRegistration(previousRegistration)
            viewModel.displayAddress(
                if (previousRestored) currentTabAddress(previousActive?.tabId) else "",
            )
            presentError(
                "Could Not Open Guest",
                errorMessage ?: "The Guest could not be attached",
            )
        }
    }

    /** Keeps both the native address bar and the embedded guest viewport above
     *  the IME. Resizing the root also shrinks the SurfaceView, whose changed
     *  callback forwards the new dimensions to the renderer process. */
    private fun configureKeyboardAvoidance() {
        ViewCompat.setOnApplyWindowInsetsListener(binding.root) { view, insets ->
            val systemBars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            view.setPadding(
                systemBars.left,
                0,
                systemBars.right,
                maxOf(systemBars.bottom, ime.bottom),
            )
            insets
        }
    }

    /** Grabs a thumbnail of the visible guest for the tab overview, then runs
     *  [next] (starting the overview). PixelCopy cannot see the renderer
     *  process's embedded surface (black / ERROR_SOURCE_NO_DATA), so the
     *  renderer draws its own view hierarchy into a PNG and ships it back.
     *  A timeout keeps the overview reachable when the renderer is stuck. */
    private fun captureSnapshotThen(next: () -> Unit) {
        val tabId = guestSurfaceController.showingTabId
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
        guestSurfaceController.captureSnapshot(tabId, SNAPSHOT_MAX_WIDTH) { bytes ->
            val bitmap = bytes?.let { android.graphics.BitmapFactory.decodeByteArray(it, 0, it.size) }
            if (bitmap != null) {
                GuestTabStore.setSnapshot(tabId, bitmap)
            } else {
                AppLog.w(TAG) { "guest snapshot for $tabId unavailable" }
            }
            binding.root.removeCallbacks(proceed)
            proceed()
        }
    }

    private fun saveGuestFile(
        request: KeelCapabilityRequest,
        name: String,
        bytes: ByteArray,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        if (pendingExport != null) {
            completion(KeelCapabilityResult.failure("Another file export is already in progress"))
            return
        }
        AppLog.i(TAG) { "guest ${request.tabId} requested a file export: $name (${bytes.size} bytes)" }
        pendingExport = PendingExport(bytes, completion)
        try {
            exportDocumentLauncher.launch(name)
        } catch (e: Exception) {
            pendingExport = null
            completion(KeelCapabilityResult.failure(e.message ?: "Could not open the file picker"))
        }
    }

    private fun onExportDestination(uri: Uri?) {
        val pending = pendingExport ?: return
        pendingExport = null
        if (uri == null) {
            pending.completion(KeelCapabilityResult.success(JSONObject().put("saved", false).toString()))
            return
        }
        lifecycleScope.launch {
            try {
                withContext(Dispatchers.IO) {
                    contentResolver.openOutputStream(uri, "wt")?.use { output ->
                        output.write(pending.bytes)
                    } ?: error("Could not open the export destination")
                }
                val result = JSONObject().put("saved", true).toString()
                pending.completion(KeelCapabilityResult.success(result))
            } catch (e: Exception) {
                AppLog.e(TAG, e) { "failed to write the guest export" }
                pending.completion(
                    KeelCapabilityResult.failure(e.message ?: "Could not write the exported file"),
                )
            }
        }
    }

    override fun onResume() {
        super.onResume()
        // Only reconcile after a trip to the tab overview: on a plain launch
        // the store is empty and applying it would blank the fresh tab.
        if (awaitingOverviewResult) {
            awaitingOverviewResult = false
            applyOverviewChanges()
        }
    }

    /** Applies what the tab overview changed while this activity was stopped:
     *  renderer teardown for closed tabs, an open request from the favorites
     *  grid, then showing whichever tab the store says is active (or a blank
     *  content area for a fresh tab). */
    private fun applyOverviewChanges() {
        if (GuestTabStore.selectionVersion == overviewSelectionVersion) return
        viewModel.invalidateNavigation()
        latestGuestAttachRevision = null
        GuestTabStore.pendingRendererClose.toList().forEach { tabId ->
            GuestTabStore.pendingRendererClose.remove(tabId)
            rendererPool.closeTab(tabId)
        }
        val openAddress = GuestTabStore.takeOpenRequest()
        if (openAddress != null) {
            val openTab = GuestTabStore.tabs().firstOrNull { it.address == openAddress }
            if (openTab == null || !openTab.isLoaded) {
                // Not open yet (or content dropped): navigate like an address
                // submission, which creates/switches the tab once resolved.
                viewModel.submit(openAddress)
                return
            }
            GuestTabStore.setActive(openTab.tabId)
        }
        val active = GuestTabStore.activeTab()
        when {
            active == null -> {
                if (guestSurfaceController.showingTabId != null) {
                    guestSurfaceController.showBlank()
                    viewModel.displayAddress("")
                    binding.etAddress.requestFocus()
                }
            }
            active.tabId != guestSurfaceController.showingTabId -> {
                if (active.isLoaded) {
                    val attachmentId = UUID.randomUUID().toString()
                    val navigationGeneration = viewModel.navigationGeneration
                    guestSurfaceController.showGuest(
                        tabId = active.tabId,
                        fingerprint = active.fingerprint!!,
                        packageBytes = active.packageBytes!!,
                        profileJson = active.profileJson!!,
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
                            if (result == RendererAttachResult.ATTACHED ||
                                guestSurfaceController.hasPendingGuest ||
                                GuestTabStore.activeTabId != active.tabId ||
                                latestGuestAttachRevision != null ||
                                !viewModel.isNavigationCurrent(navigationGeneration)
                            ) {
                                return@showGuest
                            }
                            // The cache request was rejected. Reconcile the
                            // overview selection with the surface that actually
                            // remains visible unless a newer navigation owns it.
                            val visibleTabId = guestSurfaceController.showingTabId
                            if (visibleTabId != active.tabId) {
                                GuestTabStore.setActive(visibleTabId)
                            }
                            viewModel.displayAddress(currentTabAddress(visibleTabId))
                        },
                    )
                    viewModel.displayAddress(active.address)
                } else {
                    // A tab restored from disk has no package yet: re-resolve
                    // its address through the verified navigation path.
                    viewModel.submit(active.address)
                }
            }
        }
    }

    override fun onDestroy() {
        latestGuestAttachRevision = null
        pendingExport?.completion?.invoke(KeelCapabilityResult.failure("The browser closed"))
        pendingExport = null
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
        frontRevisionRegistry.closeTabs(tabIds)
        tabIds.forEach { tabId ->
            guestFileImporter.closeTab(tabId)
            guestSpeech.closeTab(tabId)
            guestTts.closeTab(tabId)
            permissionController.clearTab(tabId)
        }
    }

    private fun performEffect(effect: HomeEffect) {
        when (effect) {
            is HomeEffect.ShowError -> presentError(effect.content.title, effect.content.message)
            is HomeEffect.ShowInvitePrompt -> promptInviteCode(effect.address, effect.domain)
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
                dialog.dismiss()
                viewModel.redeemInvite(address, code)
            }
        }
        dialog.setOnDismissListener { inviteDialog = null }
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
    private fun toggleFavorite() {
        val address = favoriteAddress() ?: return
        if (FavoriteStore.contains(address)) {
            FavoriteStore.remove(address)
        } else {
            FavoriteStore.add(title = favoriteTitle(address), address = address)
        }
        updateStar()
    }

    /** Favorites never persist invite arguments or standalone invite codes,
     *  even when the user stars an editable address before submitting it. */
    private fun favoriteAddress(): String? {
        val raw = binding.etAddress.text.toString()
        if (AddressEntry.parse(raw) is AddressEntry.StandaloneInvite) return null
        return ActrLinkInvite.strippingInviteArgs(raw)?.takeIf { it.isNotEmpty() }
    }

    /** The title of the tab at this address when it is open, else the
     *  address itself (macOS falls back to a placeholder). */
    private fun favoriteTitle(address: String): String =
        GuestTabStore.tabs().firstOrNull { it.address == address }?.title ?: address

    private fun updateStar() {
        val address = favoriteAddress()
        val favorited = address != null && FavoriteStore.contains(address)
        binding.ivStar.setColorFilter(
            Color.parseColor(if (favorited) "#FFD60A" else "#8E8E93"),
        )
    }

    private fun onBackRequested() {
        // Placeholder until guest content provides in-page navigation.
        finish()
    }

    companion object {
        private const val TAG = "HomeActivity"
        private const val SNAPSHOT_MAX_WIDTH = 540
        private const val SNAPSHOT_TIMEOUT_MS = 1000L
    }
}
