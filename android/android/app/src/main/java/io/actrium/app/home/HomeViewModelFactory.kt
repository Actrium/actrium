package io.actrium.app.home

import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import io.actrium.app.core.actr.ActrPackageVerifier
import io.actrium.app.core.actr.RealmFrontResolver
import io.actrium.app.core.actr.RealmJoinService

/** Wires the navigation state machine's domain dependencies. */
class HomeViewModelFactory(
    private val realmResolver: RealmFrontResolver,
    private val joinService: RealmJoinService,
    private val verifier: ActrPackageVerifier,
    private val guestLoader: GuestLoader = GuestLoader { },
) : ViewModelProvider.Factory {

    @Suppress("UNCHECKED_CAST")
    override fun <T : ViewModel> create(modelClass: Class<T>): T {
        require(modelClass.isAssignableFrom(HomeViewModel::class.java))
        return HomeViewModel(
            HomeNavigationStateMachine(
                realmResolver = realmResolver,
                joinService = joinService,
                verifier = verifier,
                guestLoader = guestLoader,
            ),
        ) as T
    }
}
