package io.actrium.app.home

import io.actrium.app.core.actr.ActrLinkInvite
import io.actrium.app.core.actr.ActrPackageVerifier
import io.actrium.app.core.actr.RealmFrontResolver
import io.actrium.app.core.actr.RealmJoinService
import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/** A navigation requested by the address bar or the invite sheet. */
sealed interface NavigationRequest {
    val generation: Int

    data class Realm(
        val address: String,
        val invite: RealmJoinService.Invite?,
        override val generation: Int,
    ) : NavigationRequest

    data class LocalPackage(
        val path: String,
        override val generation: Int,
    ) : NavigationRequest
}

/** One-shot UI events; delivered once, never replayed after rotation. */
sealed interface HomeEffect {
    data class ShowError(val content: ErrorContent) : HomeEffect
    data class ShowInvitePrompt(val address: String, val domain: String) : HomeEffect
}

data class ErrorContent(val title: String, val message: String) {
    companion object {
        fun of(reason: ErrorReason, detail: String): ErrorContent = when (reason) {
            ErrorReason.INVALID_ACTR_LINK -> ErrorContent("Invalid Actr Link", detail)
            ErrorReason.SIGNATURE_VERIFICATION_FAILED ->
                ErrorContent("Signature Verification Failed", detail)
            ErrorReason.REALM_LOAD_FAILED -> ErrorContent("Could Not Load Realm", detail)
            ErrorReason.WEB_NOT_SUPPORTED ->
                ErrorContent("Not Supported Yet", "Web page loading is not implemented yet.\n\n$detail")
            ErrorReason.UNRECOGNIZED_ADDRESS ->
                ErrorContent("Invalid Address", "Unrecognized address:\n$detail")
        }
    }
}

enum class ErrorReason {
    INVALID_ACTR_LINK,
    SIGNATURE_VERIFICATION_FAILED,
    REALM_LOAD_FAILED,
    WEB_NOT_SUPPORTED,
    UNRECOGNIZED_ADDRESS,
}

data class HomeUiState(
    val addressBarText: String = "",
    val loading: Boolean = false,
    val guestTitles: Map<String, String> = emptyMap(),
)

/**
 * Navigation state machine for the shell home page (single source of truth).
 *
 * Pure Kotlin, no Android imports: the whole navigation flow is unit-testable
 * on the JVM. The ViewModel only hosts it in viewModelScope and forwards its
 * outputs; the View renders [state] and performs [effects].
 *
 *  - [state]: address-bar text + loading flag; survives configuration changes.
 *  - [effects]: one-shot events (error alert, invite sheet), never replayed.
 *
 * Cancellation model (macOS navigationNonce / cancelRealmRefresh):
 *  - a new submission cancels the previous navigation via flatMapLatest in
 *    the ViewModel, so in-flight network/CPU work stops early;
 *  - the funnel is blocking and converts CancellationException into its own
 *    error result, so a generation check additionally drops stale results;
 *  - duplicate GO events therefore never produce duplicate dialogs.
 */
class HomeNavigationStateMachine(
    private val realmResolver: RealmFrontResolver,
    private val joinService: RealmJoinService,
    private val verifier: ActrPackageVerifier,
    private val guestLoader: GuestLoader = GuestLoader { },
    private val localGuestLoader: LocalGuestLoader = LocalGuestLoader { _, _ -> },
) {

    @Volatile
    private var generation = 0

    val navigationGeneration: Int get() = generation

    private val _state = MutableStateFlow(HomeUiState())
    val state = _state.asStateFlow()

    private val _effects = MutableSharedFlow<HomeEffect>(extraBufferCapacity = 8)
    val effects = _effects.asSharedFlow()

    private val _requests = MutableSharedFlow<NavigationRequest>(extraBufferCapacity = 8)
    val requests: Flow<NavigationRequest> = _requests

    fun setGuestTitle(tabId: String, title: String) {
        _state.update { state -> state.copy(guestTitles = state.guestTitles + (tabId to title)) }
    }

    /** Sets the bar text without navigating — used when the shell switches
     *  tabs or clears it for a fresh tab. */
    fun displayAddress(text: String) {
        _state.update { it.copy(addressBarText = text) }
    }

    fun isNavigationCurrent(navigationGeneration: Int): Boolean = generation == navigationGeneration

    /** Prevents an in-flight verification or attach from replacing a tab that
     *  the user explicitly selected outside the address-bar navigation flow. */
    fun invalidateNavigation() {
        generation++
        _state.update { it.copy(loading = false) }
    }

    /** Address-bar GO. Routable input is normalized into the bar. */
    fun submit(rawInput: String) {
        when (val entry = AddressEntry.parse(rawInput) ?: return) {
            is AddressEntry.Realm -> openRealm(entry.address, invite = null)
            is AddressEntry.StandaloneInvite -> openStandaloneInvite(entry.code)
            is AddressEntry.LocalPackage -> {
                _state.update { it.copy(addressBarText = entry.path) }
                startNavigation { NavigationRequest.LocalPackage(entry.path, it) }
            }
            is AddressEntry.Web -> errorDialog(ErrorReason.WEB_NOT_SUPPORTED, entry.url)
            is AddressEntry.Unsupported -> errorDialog(ErrorReason.UNRECOGNIZED_ADDRESS, entry.input)
        }
    }

    /** The invite sheet's Redeem action: re-run the navigation with the code. */
    fun redeemInvite(address: String, code: String) {
        if (code.isBlank()) return
        openRealm(address, RealmJoinService.Invite.Explicit(code.trim()))
    }

    /**
     * Runs one navigation to completion (or cancellation) inside the caller's
     * coroutine; the ViewModel invokes this from flatMapLatest on [requests].
     */
    suspend fun run(request: NavigationRequest, logger: (String) -> Unit = {}) {
        try {
            when (request) {
                is NavigationRequest.Realm -> runRealm(request, logger)
                is NavigationRequest.LocalPackage -> runLocalPackage(request, logger)
            }
        } finally {
            _state.update { it.copy(loading = false) }
        }
    }

    private fun openRealm(address: String, invite: RealmJoinService.Invite?) {
        val stripped = ActrLinkInvite.strippingInviteArgs(address)
        if (stripped == null) {
            errorDialog(ErrorReason.INVALID_ACTR_LINK, "Could not parse the actr:// address:\n$address")
            return
        }
        // The invite is a single-use secret: strip args before the address
        // reaches the bar or any persisted state (macOS ActrLinkInvite).
        val effectiveInvite = invite
            ?: ActrLinkInvite.invite(address)?.let { RealmJoinService.Invite.SharedLink(it) }
        _state.update { it.copy(addressBarText = stripped) }
        startNavigation { NavigationRequest.Realm(stripped, effectiveInvite, it) }
    }

    private fun openStandaloneInvite(code: String) {
        val address = try {
            joinService.addressForInvite(code)
        } catch (e: Exception) {
            errorDialog(ErrorReason.INVALID_ACTR_LINK, e.message ?: "The Realm invite code is invalid.")
            return
        }
        _state.update { it.copy(addressBarText = address) }
        startNavigation { NavigationRequest.Realm(address, RealmJoinService.Invite.Explicit(code), it) }
    }

    private fun startNavigation(request: (Int) -> NavigationRequest) {
        generation++
        _state.update { it.copy(loading = true) }
        _requests.tryEmit(request(generation))
    }

    private suspend fun runRealm(request: NavigationRequest.Realm, logger: (String) -> Unit) {
        logger("resolving ${request.address} (invite=${request.invite?.javaClass?.simpleName ?: "none"}, generation=${request.generation})")
        val outcome = runCatching {
            realmResolver.resolve(request.address, request.invite) { progress -> logger(progress) }
        }
        if (request.generation != generation) {
            logger("dropping stale result for ${request.address} (superseded by generation $generation)")
            return
        }
        outcome
            .onSuccess { resolved ->
                logger(
                    "Realm Front verified: ${resolved.realmName}, package=${resolved.profile.packageType}, " +
                        "key=${resolved.trustedKeyId}, sha256=${resolved.sha256Hex}, " +
                        "joined=${resolved.joinResult != null}, fallback=${resolved.usedProfileFallback}",
                )
                guestLoader.load(VerifiedRealmFront(resolved, request.generation))
            }
            .onFailure { error ->
                if (error is RealmJoinService.InviteRequiredException) {
                    _effects.tryEmit(HomeEffect.ShowInvitePrompt(error.uri, error.domain))
                } else {
                    logger("Realm loading failed for ${request.address}: $error")
                    val reason = when (error) {
                        is RealmFrontResolver.InvalidAddressException -> ErrorReason.INVALID_ACTR_LINK
                        is RealmFrontResolver.PackageVerificationException ->
                            ErrorReason.SIGNATURE_VERIFICATION_FAILED
                        else -> ErrorReason.REALM_LOAD_FAILED
                    }
                    errorDialog(reason, error.message ?: error.toString())
                }
            }
    }

    private suspend fun runLocalPackage(request: NavigationRequest.LocalPackage, logger: (String) -> Unit) {
        logger("verifying local package: ${request.path} (generation=${request.generation})")
        val outcome = runCatching { verifier.verify(File(request.path)) }
        if (request.generation != generation) {
            logger("dropping stale result for ${request.path} (superseded by generation $generation)")
            return
        }
        outcome
            .onSuccess { result ->
                logger("local package verified: key=${result.matchedKeyId} (${result.matchedKeyOrigin}), sha256=${result.sha256Hex}")
                localGuestLoader.load(result, File(request.path))
            }
            .onFailure { error ->
                logger("local package verification failed: ${request.path}: $error")
                errorDialog(ErrorReason.SIGNATURE_VERIFICATION_FAILED, error.message ?: "The package could not be verified.")
            }
    }

    private fun errorDialog(reason: ErrorReason, detail: String) {
        _effects.tryEmit(HomeEffect.ShowError(ErrorContent.of(reason, detail)))
    }
}
