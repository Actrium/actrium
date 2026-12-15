package io.actrium.app.home

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import io.actrium.app.core.log.AppLog
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Hosts [HomeNavigationStateMachine] in viewModelScope and exposes its outputs
 * to the View. Deliberately thin: all navigation decisions live in the
 * state machine, so they can be tested without Android.
 */
class HomeViewModel(
    private val stateMachine: HomeNavigationStateMachine,
    verifiedFronts: Channel<VerifiedRealmFront>,
    webNavigations: Channel<WebNavigation>,
    systemPageNavigations: Channel<SystemPageNavigation>,
) : ViewModel() {

    val state: StateFlow<HomeUiState> = stateMachine.state

    val navigationGeneration: Int get() = stateMachine.navigationGeneration

    // Verified results remain queued while no Activity is started. Each result
    // is consumed once by the Activity that is current when collection resumes.
    val verifiedFronts = verifiedFronts.receiveAsFlow()

    // Web navigations need no verification; they share the same delivery
    // channel pattern as verified Fronts.
    val webNavigations = webNavigations.receiveAsFlow()

    val systemPageNavigations = systemPageNavigations.receiveAsFlow()

    private val effectChannel = Channel<HomeEffect>(Channel.BUFFERED)
    val effects: kotlinx.coroutines.flow.Flow<HomeEffect> = effectChannel.receiveAsFlow()

    init {
        // Forward one-shot effects (the state machine uses a hot flow so a
        // rotation between emission and collection cannot lose a dialog).
        viewModelScope.launch {
            stateMachine.effects.collect { effectChannel.send(it) }
        }
        @OptIn(ExperimentalCoroutinesApi::class)
        viewModelScope.launch {
            stateMachine.requests.flatMapLatest { request ->
                kotlinx.coroutines.flow.flow {
                    runRequest(request)
                    emit(Unit)
                }
            }.collect {}
        }
    }

    private suspend fun runRequest(request: NavigationRequest) {
        try {
            withContext(Dispatchers.IO) {
                stateMachine.run(request) { message -> AppLog.d(TAG) { message.replace('\n', ' ') } }
            }
        } catch (cancelled: CancellationException) {
            // Superseded by a newer navigation (flatMapLatest); expected.
            AppLog.d(TAG) { "navigation cancelled: generation ${request.generation}" }
            throw cancelled
        }
    }

    fun submit(rawInput: String) = stateMachine.submit(rawInput)

    fun setGuestTitle(tabId: String, title: String) = stateMachine.setGuestTitle(tabId, title)

    fun displayAddress(text: String) = stateMachine.displayAddress(text)

    fun isNavigationCurrent(generation: Int): Boolean = stateMachine.isNavigationCurrent(generation)

    fun currentGeneration(): Int = stateMachine.currentGeneration()

    fun invalidateNavigation() = stateMachine.invalidateNavigation()

    fun redeemInvite(address: String, code: String) = stateMachine.redeemInvite(address, code)

    companion object {
        private const val TAG = "HomeViewModel"
    }
}
