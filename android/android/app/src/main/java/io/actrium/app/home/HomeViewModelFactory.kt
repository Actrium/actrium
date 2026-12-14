package io.actrium.app.home

import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import io.actrium.app.core.actr.ActrPackageVerifier
import io.actrium.app.core.actr.RealmFrontResolver
import io.actrium.app.core.actr.RealmJoinService
import kotlinx.coroutines.channels.Channel

/** Wires the navigation state machine's domain dependencies. */
class HomeViewModelFactory(
    private val realmResolver: RealmFrontResolver,
    private val joinService: RealmJoinService,
    private val verifier: ActrPackageVerifier,
) : ViewModelProvider.Factory {

    @Suppress("UNCHECKED_CAST")
    override fun <T : ViewModel> create(modelClass: Class<T>): T {
        require(modelClass.isAssignableFrom(HomeViewModel::class.java))
        val verifiedFronts = Channel<VerifiedRealmFront>(Channel.UNLIMITED)
        val webNavigations = Channel<WebNavigation>(Channel.UNLIMITED)
        val systemPageNavigations = Channel<SystemPageNavigation>(Channel.UNLIMITED)
        return HomeViewModel(
            stateMachine = HomeNavigationStateMachine(
                realmResolver = realmResolver,
                joinService = joinService,
                verifier = verifier,
                guestLoader = GuestLoader { resolved -> verifiedFronts.trySend(resolved) },
                webLoader = WebPageLoader { navigation -> webNavigations.trySend(navigation) },
                systemPageLoader = SystemPageLoader { navigation -> systemPageNavigations.trySend(navigation) },
            ),
            verifiedFronts = verifiedFronts,
            webNavigations = webNavigations,
            systemPageNavigations = systemPageNavigations,
        ) as T
    }
}
